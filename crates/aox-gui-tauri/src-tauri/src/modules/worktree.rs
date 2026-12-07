use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Serialize)]
pub struct WorktreeView {
    pub path: String,
    pub branch: String,
    pub base: String,
    pub dirty: bool,
    pub main: bool,
}

/// Git for Windows rejects verbatim (`\\?\`) paths, so commands and arguments
/// use the native form while the returned views keep stable, user-facing paths.
fn native_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    }
    #[cfg(not(windows))]
    {
        text.to_string()
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command
        .current_dir(PathBuf::from(native_path(cwd)))
        .args(args);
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
    let canonical = fs::canonicalize(root.trim())
        .map_err(|error| format!("invalid repository root: {error}"))?;
    Ok(PathBuf::from(native_path(&canonical)))
}

fn worktree_dir(repo: &Path) -> PathBuf {
    repo.join(".aox").join("worktrees")
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for character in name.trim().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if matches!(character, '-' | '_' | ' ' | '.') && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "worktree".to_string()
    } else {
        slug.chars().take(48).collect()
    }
}

fn is_dirty(path: &Path) -> bool {
    run_git(path, &["status", "--porcelain"]).is_ok_and(|output| !output.trim().is_empty())
}

fn parse_worktrees(repo: &Path, output: &str) -> Vec<WorktreeView> {
    let mut views = Vec::new();
    let mut path: Option<String> = None;
    let mut branch = String::new();
    let mut head = String::new();
    let flush = |path: &Option<String>,
                 branch: &mut String,
                 head: &mut String,
                 views: &mut Vec<WorktreeView>| {
        let Some(path) = path.clone() else {
            branch.clear();
            head.clear();
            return;
        };
        let branch_path = PathBuf::from(&path);
        views.push(WorktreeView {
            path: path.clone(),
            branch: if branch.is_empty() {
                head.clone()
            } else {
                branch.clone()
            },
            base: "HEAD".to_string(),
            dirty: is_dirty(&branch_path),
            main: branch_path == repo,
        });
        branch.clear();
        head.clear();
    };
    for line in output.lines() {
        if line.is_empty() {
            flush(&path, &mut branch, &mut head, &mut views);
            path = None;
            continue;
        }
        if let Some(value) = line.strip_prefix("worktree ") {
            path = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("branch refs/heads/") {
            branch = value.to_string();
        } else if let Some(value) = line.strip_prefix("HEAD ") {
            head = value.chars().take(12).collect();
        }
    }
    flush(&path, &mut branch, &mut head, &mut views);
    views
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_worktrees(project: String) -> Result<Vec<WorktreeView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let repo = repo_root(&project)?;
        let output = run_git(&repo, &["worktree", "list", "--porcelain"])?;
        Ok(parse_worktrees(&repo, &output))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn create_worktree(
    project: String,
    name: String,
    base: Option<String>,
) -> Result<WorktreeView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let repo = repo_root(&project)?;
        let slug = slugify(&name);
        let parent = worktree_dir(&repo);
        fs::create_dir_all(&parent)
            .map_err(|error| format!("failed to create worktree directory: {error}"))?;
        let path = parent.join(&slug);
        if path.exists() {
            return Err(format!("worktree already exists: {}", path.display()));
        }
        let mut branch = format!("worktree-{slug}");
        let mut suffix = 2;
        while run_git(
            &repo,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok()
        {
            branch = format!("worktree-{slug}-{suffix}");
            suffix += 1;
        }
        let base = base.unwrap_or_else(|| "HEAD".to_string());
        let path_string = native_path(&path);
        run_git(
            &repo,
            &["worktree", "add", "-b", &branch, &path_string, &base],
        )?;
        Ok(WorktreeView {
            path: path_string,
            branch,
            base,
            dirty: false,
            main: false,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn remove_worktree(project: String, path: String, force: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let repo = repo_root(&project)?;
        let allowed = worktree_dir(&repo);
        let candidate =
            fs::canonicalize(&path).map_err(|error| format!("invalid worktree path: {error}"))?;
        let allowed = fs::canonicalize(&allowed)
            .map_err(|error| format!("invalid worktree directory: {error}"))?;
        if !candidate.starts_with(&allowed) {
            return Err("refusing to remove a worktree outside .aox/worktrees".to_string());
        }
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        let candidate_string = native_path(&candidate);
        args.push(candidate_string.as_str());
        run_git(&repo, &args)?;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}
