//! Read-only Language Server Protocol seam and standard stdio provider.
//!
//! The tool never edits files. It opens documents, sends navigation requests,
//! and formats the result; a provider may be replaced behind [`LspProvider`].
#![forbid(unsafe_code)]

mod protocol;
mod stdio;
mod tool;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use aox_types::ErrorCode;
use serde::{Deserialize, Serialize};

pub use tool::LspTool;

pub const MAX_LSP_FILE_BYTES: u64 = 10_000_000;
pub const MAX_LSP_RESULTS: usize = 100;
pub const MAX_HOVER_CHARS: usize = 8_000;
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 15_000;
pub const MAX_LSP_TIMEOUT_MS: u64 = 120_000;
pub const DEFAULT_FAILURE_COOLDOWN_MS: u64 = 5_000;
pub const MAX_OPEN_DOCUMENTS: usize = 128;
pub const MAX_STDERR_BYTES: usize = 16 * 1024;

fn default_timeout_ms() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_MS
}

/// A trusted local language server. `extensions` maps lowercase leading-dot
/// extensions to LSP language ids.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LspServerConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub extensions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
    #[serde(default = "default_timeout_ms")]
    pub request_timeout_ms: u64,
}

impl LspServerConfig {
    #[must_use]
    pub fn new(name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            extensions: BTreeMap::new(),
            root: None,
            request_timeout_ms: DEFAULT_REQUEST_TIMEOUT_MS,
        }
    }

    #[must_use]
    pub fn with_extension(mut self, extension: &str, language: &str) -> Self {
        self.extensions
            .insert(extension.to_string(), language.to_string());
        self
    }

    fn validate(&self) -> Result<(), LspError> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err(LspError::InvalidConfig(
                "invalid LSP server name".to_string(),
            ));
        }
        if self.command.trim().is_empty()
            || self.command.contains('\0')
            || self.command.len() > 1_024
        {
            return Err(LspError::InvalidConfig(format!(
                "invalid command for LSP server {}",
                self.name
            )));
        }
        if self.args.len() > 64
            || self
                .args
                .iter()
                .any(|argument| argument.len() > 4_096 || argument.contains('\0'))
        {
            return Err(LspError::InvalidConfig(format!(
                "invalid arguments for LSP server {}",
                self.name
            )));
        }
        if self.env.len() > 64
            || self.env.iter().any(|(key, value)| {
                key.is_empty()
                    || key.len() > 128
                    || key.contains('=')
                    || key.contains('\0')
                    || value.len() > 8_192
                    || value.contains('\0')
            })
        {
            return Err(LspError::InvalidConfig(format!(
                "invalid environment for LSP server {}",
                self.name
            )));
        }
        if self.extensions.is_empty() {
            return Err(LspError::InvalidConfig(format!(
                "LSP server {} declares no extensions",
                self.name
            )));
        }
        for (extension, language) in &self.extensions {
            if !extension.starts_with('.')
                || extension.len() > 16
                || extension.contains('\0')
                || language.trim().is_empty()
                || language.contains('\0')
            {
                return Err(LspError::InvalidConfig(format!(
                    "invalid extension mapping {extension:?} for LSP server {}",
                    self.name
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LspOperation {
    GoToDefinition,
    FindReferences,
    Hover,
    DocumentSymbol,
    WorkspaceSymbol,
    GoToImplementation,
    PrepareCallHierarchy,
    IncomingCalls,
    OutgoingCalls,
}

impl LspOperation {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "goToDefinition" | "go_to_definition" | "definition" => Some(Self::GoToDefinition),
            "findReferences" | "find_references" | "references" => Some(Self::FindReferences),
            "hover" => Some(Self::Hover),
            "documentSymbol" | "document_symbol" => Some(Self::DocumentSymbol),
            "workspaceSymbol" | "workspace_symbol" => Some(Self::WorkspaceSymbol),
            "goToImplementation" | "go_to_implementation" | "implementation" => {
                Some(Self::GoToImplementation)
            }
            "prepareCallHierarchy" | "prepare_call_hierarchy" => Some(Self::PrepareCallHierarchy),
            "incomingCalls" | "incoming_calls" => Some(Self::IncomingCalls),
            "outgoingCalls" | "outgoing_calls" => Some(Self::OutgoingCalls),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GoToDefinition => "goToDefinition",
            Self::FindReferences => "findReferences",
            Self::Hover => "hover",
            Self::DocumentSymbol => "documentSymbol",
            Self::WorkspaceSymbol => "workspaceSymbol",
            Self::GoToImplementation => "goToImplementation",
            Self::PrepareCallHierarchy => "prepareCallHierarchy",
            Self::IncomingCalls => "incomingCalls",
            Self::OutgoingCalls => "outgoingCalls",
        }
    }

    #[must_use]
    pub fn requires_position(self) -> bool {
        !matches!(self, Self::DocumentSymbol | Self::WorkspaceSymbol)
    }

    fn method(self) -> &'static str {
        match self {
            Self::GoToDefinition => "textDocument/definition",
            Self::FindReferences => "textDocument/references",
            Self::Hover => "textDocument/hover",
            Self::DocumentSymbol => "textDocument/documentSymbol",
            Self::WorkspaceSymbol => "workspace/symbol",
            Self::GoToImplementation => "textDocument/implementation",
            Self::PrepareCallHierarchy | Self::IncomingCalls | Self::OutgoingCalls => {
                "textDocument/prepareCallHierarchy"
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspQuery {
    pub operation: LspOperation,
    pub file: PathBuf,
    /// 1-based line.
    pub line: u32,
    /// 1-based Unicode scalar index on the line.
    pub character: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspAnswer {
    pub text: String,
    pub result_count: usize,
    pub file_count: usize,
}

/// A blocking LSP provider. The tool runs queries on a blocking worker.
pub trait LspProvider: Send + Sync {
    fn query(&self, query: LspQuery) -> Result<LspAnswer, LspError>;

    /// Server names for tool descriptions and diagnostics.
    fn servers(&self) -> Vec<String> {
        Vec::new()
    }
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum LspError {
    #[error("no LSP server is configured for {0}")]
    Unavailable(String),
    #[error("LSP file does not exist: {0}")]
    MissingFile(String),
    #[error("LSP file exceeds the size limit")]
    FileTooLarge,
    #[error("invalid LSP position: {0}")]
    InvalidPosition(String),
    #[error("invalid LSP configuration: {0}")]
    InvalidConfig(String),
    #[error("LSP server error: {0}")]
    Server(String),
    #[error("LSP request timed out: {0}")]
    Timeout(String),
    #[error("LSP protocol error: {0}")]
    Protocol(String),
    #[error("LSP request failed: {0}")]
    Rpc(String),
    #[error("LSP I/O error: {0}")]
    Io(String),
}

impl LspError {
    #[must_use]
    pub fn error_code(&self) -> ErrorCode {
        match self {
            Self::InvalidPosition(_) | Self::Unavailable(_) | Self::MissingFile(_) => {
                ErrorCode::InvalidArguments
            }
            Self::FileTooLarge
            | Self::InvalidConfig(_)
            | Self::Server(_)
            | Self::Timeout(_)
            | Self::Protocol(_)
            | Self::Rpc(_)
            | Self::Io(_) => ErrorCode::ToolError,
        }
    }
}

enum SlotState {
    Stopped,
    Starting,
    Running(Arc<stdio::StdioServer>),
    Failed { message: String, failed_at: Instant },
}

struct Slot {
    state: Mutex<SlotState>,
    ready: Condvar,
}

impl Slot {
    fn new() -> Self {
        Self {
            state: Mutex::new(SlotState::Stopped),
            ready: Condvar::new(),
        }
    }
}

/// Routes a file to the first configured server for its extension and keeps
/// one lazy stdio server per configuration.
pub struct LspManager {
    workspace: PathBuf,
    configs: Vec<LspServerConfig>,
    routes: BTreeMap<String, usize>,
    slots: Vec<Slot>,
    cooldown: Duration,
}

impl LspManager {
    pub fn new(configs: Vec<LspServerConfig>, workspace: PathBuf) -> Result<Self, LspError> {
        let workspace = workspace.canonicalize().unwrap_or(workspace);
        let mut routes = BTreeMap::new();
        for (index, config) in configs.iter().enumerate() {
            config.validate()?;
            for extension in config.extensions.keys() {
                routes
                    .entry(extension.to_ascii_lowercase())
                    .or_insert(index);
            }
        }
        let slots = (0..configs.len()).map(|_| Slot::new()).collect();
        Ok(Self {
            workspace,
            configs,
            routes,
            slots,
            cooldown: Duration::from_millis(DEFAULT_FAILURE_COOLDOWN_MS),
        })
    }

    #[must_use]
    pub fn with_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    #[must_use]
    pub fn server_names(&self) -> Vec<String> {
        self.configs
            .iter()
            .map(|config| config.name.clone())
            .collect()
    }

    #[must_use]
    pub fn stderr_tail(&self, server_name: &str) -> Option<String> {
        let index = self
            .configs
            .iter()
            .position(|config| config.name == server_name)?;
        let slot = self.slots[index].state.lock().ok()?;
        match &*slot {
            SlotState::Running(server) => Some(server.stderr_tail()),
            _ => None,
        }
    }

    fn server_for(&self, file: &std::path::Path) -> Result<usize, LspError> {
        let extension = file
            .extension()
            .map(|extension| format!(".{}", extension.to_string_lossy().to_ascii_lowercase()))
            .unwrap_or_default();
        self.routes.get(&extension).copied().ok_or_else(|| {
            LspError::Unavailable(if extension.is_empty() {
                "files without an extension".to_string()
            } else {
                extension
            })
        })
    }

    fn acquire_server(&self, index: usize) -> Result<Arc<stdio::StdioServer>, LspError> {
        let slot = &self.slots[index];
        loop {
            let mut state = slot
                .state
                .lock()
                .map_err(|_| LspError::Server("LSP manager lock poisoned".to_string()))?;
            match &*state {
                SlotState::Running(server) => {
                    if server.failure().is_none() {
                        return Ok(server.clone());
                    }
                    let message = server
                        .failure()
                        .unwrap_or_else(|| "language server failed".to_string());
                    *state = SlotState::Failed {
                        message,
                        failed_at: Instant::now(),
                    };
                }
                SlotState::Starting => {
                    state = slot
                        .ready
                        .wait(state)
                        .map_err(|_| LspError::Server("LSP manager lock poisoned".to_string()))?;
                    drop(state);
                    continue;
                }
                SlotState::Failed { message, failed_at } => {
                    if failed_at.elapsed() < self.cooldown {
                        return Err(LspError::Server(message.clone()));
                    }
                    *state = SlotState::Starting;
                    drop(state);
                    return self.start_slot(index);
                }
                SlotState::Stopped => {
                    *state = SlotState::Starting;
                    drop(state);
                    return self.start_slot(index);
                }
            }
        }
    }

    fn start_slot(&self, index: usize) -> Result<Arc<stdio::StdioServer>, LspError> {
        let started =
            stdio::StdioServer::start(&self.configs[index], &self.workspace).map(Arc::new);
        let slot = &self.slots[index];
        let mut state = slot
            .state
            .lock()
            .map_err(|_| LspError::Server("LSP manager lock poisoned".to_string()))?;
        match started {
            Ok(server) => {
                *state = SlotState::Running(server.clone());
                slot.ready.notify_all();
                Ok(server)
            }
            Err(error) => {
                *state = SlotState::Failed {
                    message: error.to_string(),
                    failed_at: Instant::now(),
                };
                slot.ready.notify_all();
                Err(error)
            }
        }
    }
}

impl LspProvider for LspManager {
    fn servers(&self) -> Vec<String> {
        self.server_names()
    }

    fn query(&self, query: LspQuery) -> Result<LspAnswer, LspError> {
        let index = self.server_for(&query.file)?;
        let mut query = query;
        query.file = query.file.canonicalize().unwrap_or(query.file);
        let server = self.acquire_server(index)?;
        let result = server.query(&query, &self.workspace);
        if let Some(reason) = server.failure() {
            if let Ok(mut state) = self.slots[index].state.lock() {
                if matches!(&*state, SlotState::Running(current) if Arc::ptr_eq(current, &server)) {
                    *state = SlotState::Failed {
                        message: reason,
                        failed_at: Instant::now(),
                    };
                }
            }
        }
        result
    }
}

impl std::fmt::Debug for LspManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LspManager")
            .field("workspace", &self.workspace)
            .field("servers", &self.server_names())
            .finish_non_exhaustive()
    }
}

pub(crate) fn timeout_for(config: &LspServerConfig) -> Duration {
    Duration::from_millis(config.request_timeout_ms.clamp(1_000, MAX_LSP_TIMEOUT_MS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_and_configs_validate() {
        assert_eq!(
            LspOperation::parse("goToDefinition"),
            Some(LspOperation::GoToDefinition)
        );
        assert_eq!(
            LspOperation::parse("references"),
            Some(LspOperation::FindReferences)
        );
        assert_eq!(LspOperation::parse("rename"), None);

        let config = LspServerConfig::new("rust", "rust-analyzer").with_extension(".rs", "rust");
        assert!(config.validate().is_ok());
        let mut invalid = config.clone();
        invalid.extensions.clear();
        assert!(invalid.validate().is_err());
        let mut invalid = config;
        invalid
            .extensions
            .insert("rs".to_string(), "rust".to_string());
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn a_missing_extension_reports_unavailable() {
        let config = LspServerConfig::new("rust", "rust-analyzer").with_extension(".rs", "rust");
        let manager = LspManager::new(vec![config], PathBuf::from("E:/work")).unwrap();
        let error = manager
            .query(LspQuery {
                operation: LspOperation::Hover,
                file: PathBuf::from("E:/work/file.txt"),
                line: 1,
                character: 1,
            })
            .unwrap_err();
        assert!(matches!(error, LspError::Unavailable(_)));
        assert_eq!(error.error_code(), ErrorCode::InvalidArguments);
    }
}
