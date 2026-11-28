//! Digest-bound approval for configured MCP servers.
//!
//! Only the digest is stored; environment values and headers never enter the
//! approval file. A changed definition produces a different digest and needs a
//! new approval.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::ServerConfig;

const APPROVAL_VERSION: u32 = 1;
const APPROVAL_FILE: &str = "mcp-approvals.json";
const APPROVAL_LOCK: &str = "mcp-approvals.lock";

#[derive(Clone, Debug)]
pub struct McpApprovalStore {
    path: PathBuf,
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum ApprovalError {
    #[error("MCP approval store error: {0}")]
    Store(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalFile {
    #[serde(default = "approval_version")]
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, ApprovalRecord>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalRecord {
    workspace: String,
    name: String,
    digest: String,
}

fn approval_version() -> u32 {
    APPROVAL_VERSION
}

impl McpApprovalStore {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_approved(
        &self,
        workspace: &Path,
        name: &str,
        digest: &str,
    ) -> Result<bool, ApprovalError> {
        let file = self.read()?;
        let key = record_key(&workspace_key(workspace), name);
        Ok(file
            .servers
            .get(&key)
            .is_some_and(|record| record.digest == digest))
    }

    pub fn approve(&self, workspace: &Path, name: &str, digest: &str) -> Result<(), ApprovalError> {
        if !valid_digest(digest) {
            return Err(ApprovalError::Store("invalid server digest".to_string()));
        }
        let workspace = workspace_key(workspace);
        let key = record_key(&workspace, name);
        self.with_file(|file| {
            file.servers.insert(
                key,
                ApprovalRecord {
                    workspace: workspace.clone(),
                    name: name.to_string(),
                    digest: digest.to_string(),
                },
            );
            Ok(())
        })
    }

    pub fn revoke(&self, workspace: &Path, name: &str) -> Result<(), ApprovalError> {
        let key = record_key(&workspace_key(workspace), name);
        self.with_file(|file| {
            file.servers.remove(&key);
            Ok(())
        })
    }

    fn with_file<T>(
        &self,
        action: impl FnOnce(&mut ApprovalFile) -> Result<T, ApprovalError>,
    ) -> Result<T, ApprovalError> {
        let Some(directory) = self.path.parent() else {
            return Err(ApprovalError::Store(
                "approval path has no parent".to_string(),
            ));
        };
        fs::create_dir_all(directory).map_err(|error| {
            ApprovalError::Store(format!("failed to create approval directory: {error}"))
        })?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join(APPROVAL_LOCK))
            .map_err(|error| ApprovalError::Store(format!("approval lock: {error}")))?;
        lock.lock_exclusive()
            .map_err(|error| ApprovalError::Store(format!("approval lock: {error}")))?;
        let mut file = self.read()?;
        let result = action(&mut file)?;
        self.write(&file)?;
        let _ = FileExt::unlock(&lock);
        Ok(result)
    }

    fn read(&self) -> Result<ApprovalFile, ApprovalError> {
        if !self.path.exists() {
            return Ok(ApprovalFile {
                version: APPROVAL_VERSION,
                servers: BTreeMap::new(),
            });
        }
        let text = fs::read_to_string(&self.path)
            .map_err(|error| ApprovalError::Store(error.to_string()))?;
        let file: ApprovalFile =
            serde_json::from_str(&text).map_err(|error| ApprovalError::Store(error.to_string()))?;
        if file.version != APPROVAL_VERSION {
            return Err(ApprovalError::Store(format!(
                "unsupported approval version {}",
                file.version
            )));
        }
        Ok(file)
    }

    fn write(&self, file: &ApprovalFile) -> Result<(), ApprovalError> {
        let data = serde_json::to_vec_pretty(file)
            .map_err(|error| ApprovalError::Store(error.to_string()))?;
        let temporary = self.path.with_extension("tmp");
        fs::write(&temporary, &data).map_err(|error| ApprovalError::Store(error.to_string()))?;
        fs::rename(&temporary, &self.path).or_else(|_| {
            fs::write(&self.path, &data)
                .map_err(|error| ApprovalError::Store(error.to_string()))?;
            let _ = fs::remove_file(&temporary);
            Ok(())
        })
    }
}

#[must_use]
pub fn default_approval_store() -> Option<McpApprovalStore> {
    for variable in ["USERPROFILE", "HOME"] {
        let Some(home) = std::env::var_os(variable) else {
            continue;
        };
        return Some(McpApprovalStore::new(
            PathBuf::from(home)
                .join(".config")
                .join("aox")
                .join(APPROVAL_FILE),
        ));
    }
    None
}

/// Digest of everything that defines a server's authority. Token values are
/// represented only by their environment-variable name.
#[must_use]
pub fn server_digest(config: &ServerConfig) -> String {
    let value = serde_json::json!({
        "name": config.name,
        "command": config.command,
        "url": config.url,
        "args": config.args,
        "env": config.env,
        "headers": config.headers,
        "cwd": config.cwd,
        "sandbox": config.sandbox.map(|mode| format!("{mode:?}")),
        "enable_tools": config.enable_tools,
        "enable_resources": config.enable_resources,
        "enable_prompts": config.enable_prompts,
        "enable_instructions": config.enable_instructions,
        "auth_token_env": config.auth_token_env,
    });
    let bytes = serde_json::to_vec(&value).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(b"aox-mcp-approval-v1\0");
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn workspace_key(workspace: &Path) -> String {
    let path = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let text = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        text.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        text
    }
}

fn record_key(workspace: &str, name: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(workspace.as_bytes());
    hasher.update(b"\0");
    hasher.update(name.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .chars()
            .all(|character| character.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn config() -> ServerConfig {
        ServerConfig::new("remote", "")
            .with_url("https://example.com/mcp")
            .with_header("X-Api-Key", "secret")
    }

    #[test]
    fn approval_is_workspace_and_digest_bound() {
        let temp = TempDir::new().unwrap();
        let store = McpApprovalStore::new(temp.path().join("approvals.json"));
        let workspace = temp.path().join("work");
        std::fs::create_dir_all(&workspace).unwrap();
        let digest = server_digest(&config());
        assert!(!store.is_approved(&workspace, "remote", &digest).unwrap());
        store.approve(&workspace, "remote", &digest).unwrap();
        assert!(store.is_approved(&workspace, "remote", &digest).unwrap());

        let mut changed = config();
        changed.args.push("--new".to_string());
        let changed_digest = server_digest(&changed);
        assert_ne!(digest, changed_digest);
        assert!(!store
            .is_approved(&workspace, "remote", &changed_digest)
            .unwrap());

        let other = temp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        assert!(!store.is_approved(&other, "remote", &digest).unwrap());
        store.revoke(&workspace, "remote").unwrap();
        assert!(!store.is_approved(&workspace, "remote", &digest).unwrap());

        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(!text.contains("secret"));
    }
}
