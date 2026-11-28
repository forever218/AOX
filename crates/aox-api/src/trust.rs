use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::CoreError;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    trusted: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct TrustStore {
    path: PathBuf,
}

impl TrustStore {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn load(&self) -> TrustFileView {
        let content = fs::read_to_string(&self.path).ok();
        let file = content
            .and_then(|content| serde_json::from_str::<TrustFile>(&content).ok())
            .unwrap_or_default();
        TrustFileView {
            trusted: file.trusted,
            path: self.path.clone(),
        }
    }

    #[must_use]
    pub fn is_trusted(&self, workspace: &Path) -> bool {
        let key = workspace_key(workspace);
        self.load()
            .trusted
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(&key) || same_path(entry, &key))
    }

    pub fn grant(&self, workspace: &Path) -> Result<(), CoreError> {
        let key = workspace_key(workspace);
        let mut file = self.load();
        if !file
            .trusted
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(&key))
        {
            file.trusted.push(key);
            file.trusted.sort();
        }
        self.save(&file)
    }

    pub fn revoke(&self, workspace: &Path) -> Result<(), CoreError> {
        let key = workspace_key(workspace);
        let mut file = self.load();
        file.trusted
            .retain(|entry| !entry.eq_ignore_ascii_case(&key));
        self.save(&file)
    }

    fn save(&self, file: &TrustFileView) -> Result<(), CoreError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                CoreError::Config(format!("failed to create trust store: {error}"))
            })?;
        }
        let data = serde_json::to_vec_pretty(&TrustFile {
            trusted: file.trusted.clone(),
        })
        .map_err(|error| CoreError::Config(error.to_string()))?;
        let temporary = self.path.with_extension("json.tmp");
        fs::write(&temporary, &data)
            .map_err(|error| CoreError::Config(format!("failed to write trust store: {error}")))?;
        fs::rename(&temporary, &self.path).or_else(|_| {
            fs::write(&self.path, &data).map_err(|error| {
                CoreError::Config(format!("failed to write trust store: {error}"))
            })?;
            let _ = fs::remove_file(&temporary);
            Ok(())
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct TrustFileView {
    pub trusted: Vec<String>,
    pub path: PathBuf,
}

#[must_use]
pub fn default_trust_store() -> Option<TrustStore> {
    for variable in ["HOME", "USERPROFILE"] {
        let Some(home) = std::env::var_os(variable) else {
            continue;
        };
        return Some(TrustStore::new(
            PathBuf::from(home).join(".config/aox/trust.json"),
        ));
    }
    None
}

#[must_use]
pub fn same_workspace(left: &Path, right: &Path) -> bool {
    same_path(&workspace_key(left), &workspace_key(right))
}

fn workspace_key(workspace: &Path) -> String {
    workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
        .to_string_lossy()
        .to_string()
}

fn same_path(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.replace('/', "\\")
            .eq_ignore_ascii_case(&right.replace('/', "\\"))
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_is_explicit_and_persisted() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = TrustStore::new(temp.path().join("trust.json"));
        let workspace = temp.path().join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        assert!(!store.is_trusted(&workspace));
        store.grant(&workspace).unwrap();
        assert!(store.is_trusted(&workspace));
        store.revoke(&workspace).unwrap();
        assert!(!store.is_trusted(&workspace));
    }

    #[test]
    fn malformed_trust_file_means_untrusted() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("trust.json");
        fs::write(&path, "not json").unwrap();
        let store = TrustStore::new(path);
        assert!(store.load().trusted.is_empty());
        assert!(!store.is_trusted(temp.path()));
    }
}
