use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

use aox_types::plain_path;

use crate::SafetyVerdict;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathAccess {
    Read,
    Write,
}

#[derive(Clone, Debug)]
pub struct PathPolicy {
    workspace: Arc<RwLock<PathBuf>>,
    roots: Arc<RwLock<Vec<PathBuf>>>,
}

impl PathPolicy {
    #[must_use]
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: Arc::new(RwLock::new(workspace.into())),
            roots: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// Additional directories granted the same access as the workspace.
    #[must_use]
    pub fn with_roots(self, roots: Vec<PathBuf>) -> Self {
        *self
            .roots
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = roots;
        self
    }

    #[must_use]
    pub fn roots(&self) -> Vec<PathBuf> {
        self.roots
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        *self
            .roots
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = roots;
    }

    #[must_use]
    pub fn workspace(&self) -> PathBuf {
        self.workspace
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn set_workspace(&self, workspace: impl Into<PathBuf>) {
        *self
            .workspace
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = workspace.into();
    }

    #[must_use]
    pub fn check_read(&self, path: &Path, cwd: &Path) -> SafetyVerdict {
        self.check(path, cwd, PathAccess::Read)
    }

    #[must_use]
    pub fn check_write(&self, path: &Path, cwd: &Path) -> SafetyVerdict {
        self.check(path, cwd, PathAccess::Write)
    }

    pub(crate) fn is_protected_path(&self, path: &Path, cwd: &Path) -> bool {
        if raw_path_rejection(path).is_some() {
            return false;
        }
        let absolute = if path.is_absolute() {
            plain_path(path)
        } else {
            plain_path(&cwd.join(path))
        };
        let Ok(resolved) = canonicalize_future(&absolute) else {
            return false;
        };
        protected(&resolved)
    }

    #[must_use]
    pub fn check(&self, path: &Path, cwd: &Path, access: PathAccess) -> SafetyVerdict {
        if let Some(reason) = raw_path_rejection(path) {
            return SafetyVerdict::Deny(reason);
        }
        let absolute = if path.is_absolute() {
            plain_path(path)
        } else {
            plain_path(&cwd.join(path))
        };
        let Ok(resolved) = canonicalize_future(&absolute) else {
            return SafetyVerdict::Deny("path cannot be resolved".to_string());
        };
        let workspace = self
            .workspace()
            .canonicalize()
            .map(|workspace| plain_path(&workspace))
            .unwrap_or_else(|_| plain_path(&self.workspace()));

        if protected(&resolved) {
            return match access {
                PathAccess::Write => {
                    SafetyVerdict::Deny("path is protected from writes".to_string())
                }
                PathAccess::Read => {
                    SafetyVerdict::AskProtected("protected path requires approval".to_string())
                }
            };
        }

        if within(&resolved, &workspace) {
            return SafetyVerdict::Allow;
        }
        if self.roots().iter().any(|root| {
            let root = root
                .canonicalize()
                .map(|root| plain_path(&root))
                .unwrap_or_else(|_| plain_path(root));
            within(&resolved, &root)
        }) {
            return SafetyVerdict::Allow;
        }
        SafetyVerdict::Ask("path is outside the workspace".to_string())
    }
}

fn raw_path_rejection(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() {
        return Some("path is empty".to_string());
    }
    // Windows canonicalize returns `\\?\C:\...`; that is a verbatim local path,
    // not a network share. Normalize it before the generic UNC rejection so a
    // session opened with a canonical workspace stays usable.
    let path = plain_path(path);
    let text = path.to_string_lossy();
    if text.contains('\0') {
        return Some("path contains NUL".to_string());
    }
    if text.starts_with('~') {
        return Some("home-directory expansion is not allowed".to_string());
    }
    if text.contains('$') || text.contains('%') {
        return Some("environment expansion is not allowed".to_string());
    }
    let lower = text.to_ascii_lowercase();
    if text.starts_with(r"\\.\")
        || lower.starts_with(r"\\?\volume")
        || lower.starts_with(r"\\?\globalroot")
        || lower.starts_with(r"\\?\pipe")
        || lower.starts_with(r"\\?\device")
    {
        return Some("device paths are not allowed".to_string());
    }
    if text.starts_with("\\\\") || text.starts_with("//") {
        return Some("UNC paths are not allowed".to_string());
    }
    if is_blocked_device_path(&text) {
        return Some("device paths are not allowed".to_string());
    }
    for component in path.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        let part = part.to_string_lossy();
        if part.ends_with('.') || part.ends_with(' ') {
            return Some("path component has a trailing dot or space".to_string());
        }
        if is_device_name(&part) {
            return Some("device names are not allowed".to_string());
        }
        #[cfg(windows)]
        if part.contains(':') {
            return Some("alternate data streams are not allowed".to_string());
        }
    }
    None
}

fn is_blocked_device_path(path: &str) -> bool {
    matches!(
        path,
        "/dev/zero"
            | "/dev/random"
            | "/dev/urandom"
            | "/dev/full"
            | "/dev/stdin"
            | "/dev/tty"
            | "/dev/console"
            | "/dev/stdout"
            | "/dev/stderr"
            | "/dev/fd/0"
            | "/dev/fd/1"
            | "/dev/fd/2"
    ) || (path.starts_with("/proc/")
        && (path.ends_with("/fd/0") || path.ends_with("/fd/1") || path.ends_with("/fd/2")))
}

fn is_device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn canonicalize_future(path: &Path) -> std::io::Result<PathBuf> {
    if path.exists() {
        return path.canonicalize().map(|path| plain_path(&path));
    }
    let mut existing = path.to_path_buf();
    let mut suffix = Vec::new();
    while !existing.exists() {
        let name = existing
            .file_name()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "missing path"))?;
        suffix.push(name.to_os_string());
        existing = existing
            .parent()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "missing root"))?
            .to_path_buf();
    }
    let mut base = plain_path(&existing.canonicalize()?);
    for part in suffix.iter().rev() {
        base.push(part);
    }
    Ok(base)
}

fn within(path: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let path = path.to_string_lossy().to_ascii_lowercase();
        let root = root.to_string_lossy().to_ascii_lowercase();
        path == root || path.starts_with(&(root.clone() + "\\")) || path.starts_with(&(root + "/"))
    } else {
        path.starts_with(root)
    }
}

fn protected(path: &Path) -> bool {
    let case_insensitive = cfg!(windows);
    let parts = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => {
                let part = part.to_string_lossy();
                Some(if case_insensitive {
                    part.to_ascii_lowercase()
                } else {
                    part.into_owned()
                })
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut memory = false;
    let mut index = 0;
    while index < parts.len() {
        if parts[index] == ".aox" && parts.get(index + 1).is_some_and(|part| part == "memory") {
            memory = true;
            index += 2;
            continue;
        }
        if matches!(parts[index].as_str(), ".git" | ".aox" | ".vscode" | ".idea") {
            return true;
        }
        index += 1;
    }
    if memory {
        return false;
    }
    path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        let name = if case_insensitive {
            name.to_ascii_lowercase()
        } else {
            name.into_owned()
        };
        matches!(
            name.as_str(),
            ".bashrc"
                | ".bash_profile"
                | ".zshrc"
                | ".profile"
                | ".gitconfig"
                | "settings.json"
                | "aox-policy.toml"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_shares_are_rejected() {
        assert_eq!(
            raw_path_rejection(Path::new(r"\\server\share\file.txt")),
            Some("UNC paths are not allowed".to_string())
        );
        assert_eq!(
            raw_path_rejection(Path::new(r"\\?\UNC\server\share\file.txt")),
            Some("UNC paths are not allowed".to_string())
        );
        assert_eq!(
            raw_path_rejection(Path::new(r"\\?\Volume{0123}\Windows\System32")),
            Some("device paths are not allowed".to_string())
        );
        assert_eq!(
            raw_path_rejection(Path::new(r"\\?\GLOBALROOT\Device\HarddiskVolume1")),
            Some("device paths are not allowed".to_string())
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_verbatim_drive_path_is_not_a_network_share() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let plain = PathBuf::from(aox_types::display_path(&workspace));
        let verbatim = PathBuf::from(format!(r"\\?\{}", plain.display()));
        // Both the verbatim workspace Rust hands back from canonicalize and a
        // plain path from the model must be treated as the same directory.
        for root in [&workspace, &plain] {
            let policy = PathPolicy::new(root);
            assert_eq!(policy.check_read(&verbatim, root), SafetyVerdict::Allow);
            let file = verbatim.join("notes.txt");
            assert_eq!(policy.check_write(&file, root), SafetyVerdict::Allow);
        }
    }

    #[test]
    fn a_relative_path_resolves_inside_the_workspace() {
        let temp = tempfile::TempDir::new().unwrap();
        let policy = PathPolicy::new(temp.path());
        assert_eq!(
            policy.check_write(Path::new("notes.txt"), temp.path()),
            SafetyVerdict::Allow
        );
    }
}
