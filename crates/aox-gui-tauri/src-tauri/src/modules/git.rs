use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Serialize)]
pub struct GitFileChange {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct GitSummary {
    pub branch: String,
    pub base: String,
    pub files: Vec<GitFileChange>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GitFileDiff {
    pub text: String,
    pub truncated: bool,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn git_summary(project: String) -> Result<GitSummary, String> {
    tauri::async_runtime::spawn_blocking(move || git_summary_sync(&project))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn git_file_diff(project: String, path: String) -> Result<GitFileDiff, String> {
    tauri::async_runtime::spawn_blocking(move || git_file_diff_sync(&project, &path))
        .await
        .map_err(|error| error.to_string())?
}

fn run_git(project: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.current_dir(project).args(args);
    // The GUI has no console; a child console app would flash a window.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .output()
        .map_err(|error| format!("failed to run git: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn repo_root(project: &str) -> Result<PathBuf, String> {
    let project =
        fs::canonicalize(project).map_err(|error| format!("invalid project folder: {error}"))?;
    let root = run_git(&project, &["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(root.trim()))
}

fn base_branch(repo: &Path) -> String {
    if let Ok(remote) = run_git(
        repo,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        let value = remote.trim();
        return value.strip_prefix("origin/").unwrap_or(value).to_string();
    }
    for candidate in ["main", "master"] {
        let reference = format!("refs/heads/{candidate}");
        if run_git(
            repo,
            &["show-ref", "--verify", "--quiet", reference.as_str()],
        )
        .is_ok()
        {
            return candidate.to_string();
        }
    }
    "HEAD".to_string()
}

fn status_map(repo: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(output) = run_git(repo, &["status", "--porcelain=v1"]) else {
        return map;
    };
    for line in output.lines() {
        if line.len() < 4 {
            continue;
        }
        let code = line[..2].trim().to_string();
        let mut path = line[3..].trim().to_string();
        if let Some((_, target)) = path.split_once(" -> ") {
            path = target.to_string();
        }
        map.insert(path.trim_matches('"').to_string(), code);
    }
    map
}

fn git_summary_sync(project: &str) -> Result<GitSummary, String> {
    let repo = repo_root(project)?;
    let branch = run_git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "HEAD".to_string())
        .trim()
        .to_string();
    let base = base_branch(&repo);
    let statuses = status_map(&repo);

    let mut files: BTreeMap<String, GitFileChange> = BTreeMap::new();
    let numstat = run_git(&repo, &["diff", "--numstat", &base]).unwrap_or_default();
    for line in numstat.lines() {
        let mut parts = line.split('\t');
        let additions = parts.next().and_then(|value| value.parse::<u64>().ok());
        let deletions = parts.next().and_then(|value| value.parse::<u64>().ok());
        let Some(path) = parts.next() else {
            continue;
        };
        let path = path.to_string();
        let status = statuses
            .get(&path)
            .map_or_else(|| "modified".to_string(), |code| classify(code));
        files.insert(
            path.clone(),
            GitFileChange {
                path,
                additions: additions.unwrap_or(0),
                deletions: deletions.unwrap_or(0),
                status,
            },
        );
    }

    for (path, code) in &statuses {
        if code != "??" || files.contains_key(path) {
            continue;
        }
        let full = repo.join(path);
        let (additions, binary) = count_lines(&full);
        if binary {
            continue;
        }
        files.insert(
            path.clone(),
            GitFileChange {
                path: path.clone(),
                additions,
                deletions: 0,
                status: "untracked".to_string(),
            },
        );
    }

    Ok(GitSummary {
        branch,
        base,
        files: files.into_values().collect(),
    })
}

fn classify(code: &str) -> String {
    if code.contains('A') {
        "added".to_string()
    } else if code.contains('D') {
        "deleted".to_string()
    } else if code.contains('R') {
        "renamed".to_string()
    } else if code == "??" {
        "untracked".to_string()
    } else {
        "modified".to_string()
    }
}

fn count_lines(path: &Path) -> (u64, bool) {
    let Ok(bytes) = fs::read(path) else {
        return (0, false);
    };
    if bytes.contains(&0) {
        return (0, true);
    }
    let text = String::from_utf8_lossy(&bytes);
    (text.lines().count() as u64, false)
}

fn git_file_diff_sync(project: &str, path: &str) -> Result<GitFileDiff, String> {
    let repo = repo_root(project)?;
    let base = base_branch(&repo);
    let statuses = status_map(&repo);
    let untracked = statuses.get(path).is_some_and(|code| code == "??");

    if untracked {
        let full = repo.join(path);
        let canonical =
            fs::canonicalize(&full).map_err(|error| format!("invalid path: {error}"))?;
        if !canonical.starts_with(&repo) {
            return Err("the path is outside the repository".to_string());
        }
        let bytes = fs::read(&canonical).map_err(|error| error.to_string())?;
        if bytes.contains(&0) {
            return Ok(GitFileDiff {
                text: String::new(),
                truncated: false,
            });
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let truncated = lines.len() > 2000;
        let lines = lines.into_iter().take(2000);
        let mut output = format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
            lines.clone().count()
        );
        for line in lines {
            output.push('+');
            output.push_str(line);
            output.push('\n');
        }
        return Ok(GitFileDiff {
            text: output,
            truncated,
        });
    }

    let mut output = run_git(&repo, &["diff", "--no-color", &base, "--", path])?;
    let truncated = output.len() > 4_000_000;
    if truncated {
        let mut cut = 4_000_000;
        while cut > 0 && !output.is_char_boundary(cut) {
            cut -= 1;
        }
        output.truncate(cut);
    }
    Ok(GitFileDiff {
        text: output,
        truncated,
    })
}
