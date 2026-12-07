use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use aox_sandbox::{default_provider, SandboxMode, SandboxProvider};
use aox_tools::Tool;
use aox_types::SessionId;
use serde_json::json;
use tokio::sync::broadcast;
use tokio::sync::mpsc as async_mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::client::{McpClient, McpError};
use crate::config::ServerConfig;
use crate::oauth::{
    default_oauth_store, OAuthAttemptView, OAuthPhase, OAuthStore, OAuthTokenProvider,
};
use crate::protocol::InitializeResult;
use crate::tool::{unique_tool_name, McpPromptTool, McpResourceTool, McpTool, ResourceAction};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum McpServerState {
    Connected,
    NeedsAuth,
    Failed,
    Disabled,
}

impl McpServerState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::NeedsAuth => "needs-auth",
            Self::Failed => "failed",
            Self::Disabled => "disabled",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpServerStatus {
    pub name: String,
    pub connected: bool,
    pub state: McpServerState,
    pub tools: usize,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub sandbox: Option<SandboxMode>,
    /// Set when explicit OAuth authorization is required.
    pub needs_auth: bool,
    /// Authorization URL of the active attempt, when one is waiting for a browser.
    pub auth_url: Option<String>,
}

#[derive(Clone)]
pub struct McpManager {
    inner: Arc<ManagerInner>,
}

struct ManagerInner {
    clients: Arc<RwLock<BTreeMap<String, McpClient>>>,
    elicitation: crate::client::ElicitationSlot,
    snapshot: Arc<RwLock<ToolSnapshot>>,
    errors: Arc<Mutex<Vec<String>>>,
    instructions: Arc<RwLock<BTreeMap<String, String>>>,
    prompts: Arc<RwLock<Vec<crate::client::PromptInfo>>>,
    sampling: crate::client::SamplingSlot,
    roots: crate::client::RootsSlot,
    commands: async_mpsc::UnboundedSender<ManagerCommand>,
    oauth: Arc<Mutex<BTreeMap<String, crate::oauth::OAuthFlow>>>,
    shutdown: CancellationToken,
    thread: Mutex<Option<JoinHandle<()>>>,
}

type Reply<T> = std::sync::mpsc::SyncSender<Result<T, String>>;

enum ManagerCommand {
    Refresh,
    NotifyRootsChanged,
    Restart {
        server: String,
        reply: Reply<()>,
    },
    SetEnabled {
        server: String,
        enabled: bool,
        reply: Reply<()>,
    },
    Add {
        config: Box<ServerConfig>,
        reply: Reply<()>,
    },
    Edit {
        config: Box<ServerConfig>,
        reply: Reply<()>,
    },
    Remove {
        server: String,
        reply: Reply<()>,
    },
    Probe {
        server: String,
        reply: Reply<McpProbeView>,
    },
    OAuthStart {
        server: String,
        reply: Reply<crate::oauth::OAuthAttempt>,
    },
    OAuthCancel {
        server: String,
        reply: Reply<()>,
    },
    OAuthAuthorized {
        server: String,
    },
    Disconnected {
        server: String,
    },
    AutoReconnect {
        server: String,
        attempt: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpProbeView {
    pub server: String,
    pub ok: bool,
    pub tools: Vec<String>,
    pub tool_count: usize,
    pub duration_ms: u64,
    pub error: Option<String>,
}

#[derive(Clone)]
struct ManagerShared {
    clients: Arc<RwLock<BTreeMap<String, McpClient>>>,
    elicitation: crate::client::ElicitationSlot,
    snapshot: Arc<RwLock<ToolSnapshot>>,
    errors: Arc<Mutex<Vec<String>>>,
    instructions: Arc<RwLock<BTreeMap<String, String>>>,
    prompts: Arc<RwLock<Vec<crate::client::PromptInfo>>>,
    sampling: crate::client::SamplingSlot,
    roots: crate::client::RootsSlot,
    auth_scopes: Arc<Mutex<BTreeMap<String, Vec<String>>>>,
}

#[derive(Default)]
struct ToolSnapshot {
    tools: Vec<Arc<dyn Tool>>,
    statuses: Vec<McpServerStatus>,
}

struct Ready {
    clients: BTreeMap<String, McpClient>,
    inits: BTreeMap<String, InitializeResult>,
    tool_defs: BTreeMap<String, Vec<crate::protocol::ToolDef>>,
    tools: Vec<Arc<dyn Tool>>,
    errors: Vec<String>,
    instructions: BTreeMap<String, String>,
    prompts: Vec<crate::client::PromptInfo>,
    statuses: Vec<McpServerStatus>,
}

impl McpManager {
    pub fn start(servers: &[ServerConfig], workspace: &Path) -> Result<Self, McpError> {
        Self::start_with_sandbox(servers, workspace, default_provider())
    }

    pub fn start_with_session(
        servers: &[ServerConfig],
        workspace: &Path,
        session: Option<SessionId>,
    ) -> Result<Self, McpError> {
        Self::start_with_sandbox_and_session(servers, workspace, default_provider(), session)
    }

    pub fn start_with_sandbox_and_session(
        servers: &[ServerConfig],
        workspace: &Path,
        sandbox: Arc<dyn SandboxProvider>,
        session: Option<SessionId>,
    ) -> Result<Self, McpError> {
        if session.is_some() {
            let mut stamped = servers.to_vec();
            for server in &mut stamped {
                server.session = session;
            }
            return Self::start_with_sandbox(&stamped, workspace, sandbox);
        }
        Self::start_with_sandbox(servers, workspace, sandbox)
    }

    pub fn start_with_sandbox(
        servers: &[ServerConfig],
        workspace: &Path,
        sandbox: Arc<dyn SandboxProvider>,
    ) -> Result<Self, McpError> {
        let mut names = BTreeSet::new();
        let mut startup_budget = Duration::from_secs(10);
        for server in servers {
            server.validate().map_err(|error| McpError::Startup {
                server: server.name.clone(),
                message: error.to_string(),
            })?;
            if !names.insert(server.name.clone()) {
                return Err(McpError::Startup {
                    server: server.name.clone(),
                    message: "duplicate MCP server name".to_string(),
                });
            }
            startup_budget = startup_budget.max(server.startup_timeout);
        }
        startup_budget += Duration::from_secs(10);

        let shutdown = CancellationToken::new();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let configs = servers.to_vec();
        let workspace = workspace.to_path_buf();
        let thread_shutdown = shutdown.clone();
        let thread_sandbox = sandbox.clone();
        let shared = ManagerShared {
            clients: Arc::new(RwLock::new(BTreeMap::new())),
            elicitation: Arc::new(RwLock::new(None)),
            snapshot: Arc::new(RwLock::new(ToolSnapshot::default())),
            errors: Arc::new(Mutex::new(Vec::new())),
            instructions: Arc::new(RwLock::new(BTreeMap::new())),
            prompts: Arc::new(RwLock::new(Vec::new())),
            sampling: Arc::new(RwLock::new(None)),
            roots: Arc::new(RwLock::new(encode_roots(std::slice::from_ref(&workspace)))),
            auth_scopes: Arc::new(Mutex::new(BTreeMap::new())),
        };
        let thread_shared = shared.clone();
        let (commands, command_rx) = async_mpsc::unbounded_channel();
        let thread_commands = commands.clone();
        let oauth = Arc::new(Mutex::new(BTreeMap::new()));
        let thread_oauth = oauth.clone();
        let thread_configs = configs.clone();
        let thread_workspace = workspace.clone();
        let thread = std::thread::Builder::new()
            .name("aox-mcp".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build();
                let Ok(runtime) = runtime else {
                    let _ = ready_tx.send(Err(McpError::Startup {
                        server: "mcp".to_string(),
                        message: "failed to create the MCP runtime".to_string(),
                    }));
                    return;
                };
                runtime.block_on(async move {
                    let ready = start_servers(
                        thread_configs.clone(),
                        thread_workspace.clone(),
                        thread_shutdown.clone(),
                        thread_sandbox.clone(),
                        thread_shared.elicitation.clone(),
                        thread_shared.sampling.clone(),
                        thread_shared.roots.clone(),
                    )
                    .await;
                    let ready = match ready {
                        Ok(ready) => ready,
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                            return;
                        }
                    };
                    *thread_shared
                        .clients
                        .write()
                        .unwrap_or_else(|p| p.into_inner()) = ready.clients.clone();
                    *thread_shared
                        .instructions
                        .write()
                        .unwrap_or_else(|p| p.into_inner()) = ready.instructions.clone();
                    *thread_shared
                        .errors
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = ready.errors.clone();
                    *thread_shared
                        .prompts
                        .write()
                        .unwrap_or_else(|p| p.into_inner()) = ready.prompts.clone();
                    {
                        let mut slot = thread_shared
                            .snapshot
                            .write()
                            .unwrap_or_else(|p| p.into_inner());
                        slot.tools = ready.tools;
                        slot.statuses = ready.statuses;
                    }
                    let _ = ready_tx.send(Ok(()));
                    supervise(
                        thread_configs,
                        ready.clients,
                        ready.inits,
                        ready.tool_defs,
                        thread_shared,
                        command_rx,
                        thread_commands,
                        thread_oauth,
                        thread_shutdown,
                        thread_workspace,
                        thread_sandbox,
                    )
                    .await;
                });
            })
            .map_err(|error| McpError::Startup {
                server: "mcp".to_string(),
                message: error.to_string(),
            })?;

        match ready_rx.recv_timeout(startup_budget) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                shutdown.cancel();
                let _ = thread.join();
                return Err(error);
            }
            Err(error) => {
                shutdown.cancel();
                let _ = thread.join();
                return Err(McpError::Startup {
                    server: "mcp".to_string(),
                    message: format!("MCP startup timed out: {error}"),
                });
            }
        }
        Ok(Self {
            inner: Arc::new(ManagerInner {
                clients: shared.clients,
                elicitation: shared.elicitation,
                snapshot: shared.snapshot,
                errors: shared.errors,
                instructions: shared.instructions,
                prompts: shared.prompts,
                sampling: shared.sampling.clone(),
                roots: shared.roots.clone(),
                commands,
                oauth,
                shutdown,
                thread: Mutex::new(Some(thread)),
            }),
        })
    }

    #[must_use]
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.inner
            .snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tools
            .clone()
    }

    /// Requests a tool rebuild from every connected server. The swapped
    /// snapshot is all-or-nothing for readers.
    pub fn refresh_tools(&self) {
        let _ = self.inner.commands.send(ManagerCommand::Refresh);
    }

    #[must_use]
    pub fn client(&self, server: &str) -> Option<McpClient> {
        self.inner
            .clients
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(server)
            .cloned()
    }

    #[must_use]
    pub fn errors(&self) -> Vec<String> {
        self.inner
            .errors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Restarts one configured server and republishes its tools.
    pub fn restart(&self, server: &str) -> Result<(), String> {
        self.call(|reply| ManagerCommand::Restart {
            server: server.to_string(),
            reply,
        })
    }

    pub fn set_enabled(&self, server: &str, enabled: bool) -> Result<(), String> {
        self.call(|reply| ManagerCommand::SetEnabled {
            server: server.to_string(),
            enabled,
            reply,
        })
    }

    pub fn add_server(&self, config: ServerConfig) -> Result<(), String> {
        self.call(|reply| ManagerCommand::Add {
            config: Box::new(config),
            reply,
        })
    }

    pub fn edit_server(&self, config: ServerConfig) -> Result<(), String> {
        self.call(|reply| ManagerCommand::Edit {
            config: Box::new(config),
            reply,
        })
    }

    /// Removes one server configuration and closes its connection.
    pub fn remove_server(&self, server: &str) -> Result<(), String> {
        self.call(|reply| ManagerCommand::Remove {
            server: server.to_string(),
            reply,
        })
    }

    pub fn probe(&self, server: &str) -> Result<McpProbeView, String> {
        self.call(|reply| ManagerCommand::Probe {
            server: server.to_string(),
            reply,
        })
    }

    pub fn begin_oauth(&self, server: &str) -> Result<OAuthAttemptView, String> {
        self.call(|reply| ManagerCommand::OAuthStart {
            server: server.to_string(),
            reply,
        })
    }

    pub fn cancel_oauth(&self, server: &str) -> Result<(), String> {
        self.call(|reply| ManagerCommand::OAuthCancel {
            server: server.to_string(),
            reply,
        })
    }

    /// Installs the host's elicitation handler for every connection, including
    /// connections created by a later restart.
    pub fn set_elicitation_handler(
        &self,
        handler: Option<Arc<dyn crate::client::ElicitationHandler>>,
    ) {
        *self
            .inner
            .elicitation
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = handler;
    }

    /// Installs the host sampling handler for `sampling/createMessage`.
    pub fn set_sampling_handler(&self, handler: Option<Arc<dyn crate::client::SamplingHandler>>) {
        *self
            .inner
            .sampling
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = handler;
    }

    /// Replaces the host roots visible to MCP servers and broadcasts
    /// `notifications/roots/list_changed` to every connected server.
    pub fn set_roots(&self, roots: &[PathBuf]) {
        *self
            .inner
            .roots
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = encode_roots(roots);
        let _ = self.inner.commands.send(ManagerCommand::NotifyRootsChanged);
    }

    #[must_use]
    pub fn oauth_status(&self, server: &str) -> Option<OAuthAttemptView> {
        self.inner
            .oauth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(server)
            .map(|flow| flow.current())
    }

    fn call<T>(&self, command: impl FnOnce(Reply<T>) -> ManagerCommand) -> Result<T, String> {
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        self.inner
            .commands
            .send(command(reply))
            .map_err(|_| "the MCP manager is closed".to_string())?;
        response
            .recv_timeout(Duration::from_secs(65))
            .map_err(|_| "the MCP manager did not respond".to_string())?
    }

    #[must_use]
    pub fn statuses(&self) -> Vec<McpServerStatus> {
        self.inner
            .snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .statuses
            .clone()
    }

    /// Prompt metadata discovered at connect time. It is refreshed on
    /// reconnect; a prompt change that does not reconnect is picked up by the
    /// `mcp` tool's list action.
    #[must_use]
    pub fn prompts(&self) -> Vec<crate::client::PromptInfo> {
        self.inner
            .prompts
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub async fn prompt(
        &self,
        server: &str,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, crate::client::McpError> {
        let client = self
            .client(server)
            .ok_or_else(|| crate::client::McpError::Closed {
                server: server.to_string(),
                message: "server is not connected".to_string(),
            })?;
        client
            .get_prompt(
                name,
                arguments,
                Duration::from_secs(30),
                CancellationToken::new(),
            )
            .await
    }

    #[must_use]
    pub fn instructions(&self) -> Vec<(String, String)> {
        self.inner
            .instructions
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(server, text)| (server.clone(), text.clone()))
            .collect()
    }

    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
        let thread = self
            .inner
            .thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

impl Drop for ManagerInner {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn auth_source(
    config: &ServerConfig,
) -> Result<Option<Arc<dyn crate::transport::TokenSource>>, McpError> {
    let Some(oauth) = &config.oauth else {
        return Ok(None);
    };
    let url = config.url.clone().ok_or_else(|| McpError::Auth {
        server: config.name.clone(),
        message: "OAuth requires an HTTP URL".to_string(),
    })?;
    let store = oauth
        .store_path
        .clone()
        .map(OAuthStore::new)
        .or_else(default_oauth_store)
        .ok_or_else(|| McpError::Auth {
            server: config.name.clone(),
            message: "no OAuth grant store is available".to_string(),
        })?;
    let provider = OAuthTokenProvider::new(store, config.name.clone(), url, oauth.clone())
        .map_err(|error| McpError::Auth {
            server: config.name.clone(),
            message: error.to_string(),
        })?;
    Ok(Some(Arc::new(provider)))
}

fn encode_roots(paths: &[PathBuf]) -> Vec<serde_json::Value> {
    let mut encoded = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, path) in paths.iter().enumerate() {
        let Ok(url) = reqwest::Url::from_file_path(path) else {
            continue;
        };
        let uri = url.to_string();
        if !seen.insert(uri.clone()) {
            continue;
        }
        let name = if index == 0 {
            "workspace".to_string()
        } else {
            path.file_name()
                .map(|part| part.to_string_lossy().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| uri.clone())
        };
        encoded.push(json!({"uri": uri, "name": name}));
    }
    encoded
}

#[allow(clippy::too_many_arguments)]
async fn connect_server(
    config: &ServerConfig,
    workspace: &Path,
    shutdown: CancellationToken,
    sandbox: &Arc<dyn SandboxProvider>,
    elicitation: &crate::client::ElicitationSlot,
    sampling: &crate::client::SamplingSlot,
    roots: &crate::client::RootsSlot,
) -> Result<(McpClient, InitializeResult, Vec<crate::protocol::ToolDef>), McpError> {
    match auth_source(config) {
        Ok(Some(auth)) if !auth.has_grant() => Err(McpError::Auth {
            server: config.name.clone(),
            message: "authorization required".to_string(),
        }),
        Ok(auth) => {
            // A client owns a child token: closing or restarting one server
            // must not cancel every other connection or the supervisor.
            McpClient::connect(
                config,
                workspace,
                shutdown.child_token(),
                sandbox,
                auth,
                elicitation.clone(),
                sampling.clone(),
                roots.clone(),
            )
            .await
        }
        Err(error) => Err(error),
    }
}

fn failed_status(config: &ServerConfig, message: &str) -> McpServerStatus {
    McpServerStatus {
        name: config.name.clone(),
        connected: false,
        state: McpServerState::Failed,
        tools: 0,
        error: Some(message.to_string()),
        error_code: None,
        sandbox: config.sandbox,
        needs_auth: false,
        auth_url: None,
    }
}

fn disabled_status(config: &ServerConfig) -> McpServerStatus {
    McpServerStatus {
        name: config.name.clone(),
        connected: false,
        state: McpServerState::Disabled,
        tools: 0,
        error: None,
        error_code: None,
        sandbox: config.sandbox,
        needs_auth: false,
        auth_url: None,
    }
}

async fn start_servers(
    configs: Vec<ServerConfig>,
    workspace: PathBuf,
    shutdown: CancellationToken,
    sandbox: Arc<dyn SandboxProvider>,
    elicitation: crate::client::ElicitationSlot,
    sampling: crate::client::SamplingSlot,
    roots: crate::client::RootsSlot,
) -> Result<Ready, McpError> {
    let mut set = JoinSet::new();
    let mut disabled = Vec::new();
    for config in configs {
        if !config.enabled {
            disabled.push(config);
            continue;
        }
        let workspace = workspace.clone();
        let shutdown = shutdown.clone();
        let sandbox = sandbox.clone();
        let elicitation = elicitation.clone();
        let sampling = sampling.clone();
        let roots = roots.clone();
        set.spawn(async move {
            let name = config.name.clone();
            let result = connect_server(
                &config,
                &workspace,
                shutdown,
                &sandbox,
                &elicitation,
                &sampling,
                &roots,
            )
            .await;
            (config, name, result)
        });
    }
    let mut clients = BTreeMap::new();
    let mut inits = BTreeMap::new();
    let mut errors = Vec::new();
    let mut statuses = disabled
        .iter()
        .map(disabled_status)
        .collect::<Vec<McpServerStatus>>();
    let mut connected = Vec::new();
    while let Some(joined) = set.join_next().await {
        let Ok((config, name, result)) = joined else {
            continue;
        };
        match result {
            Ok((client, init, tools)) => {
                clients.insert(name.clone(), client.clone());
                inits.insert(name.clone(), init.clone());
                statuses.push(McpServerStatus {
                    name: name.clone(),
                    connected: true,
                    state: McpServerState::Connected,
                    tools: tools.len(),
                    error: None,
                    error_code: None,
                    sandbox: config.sandbox,
                    needs_auth: false,
                    auth_url: None,
                });
                connected.push((config, client, init, tools));
            }
            Err(error) => {
                errors.push(format!("{name}: {error}"));
                let needs_auth = matches!(error, McpError::Auth { .. });
                statuses.push(McpServerStatus {
                    name: name.clone(),
                    connected: false,
                    state: if needs_auth {
                        McpServerState::NeedsAuth
                    } else {
                        McpServerState::Failed
                    },
                    tools: 0,
                    error: Some(error.to_string()),
                    error_code: Some(error.code().to_string()),
                    sandbox: config.sandbox,
                    needs_auth,
                    auth_url: None,
                });
                if config.fail_on_startup {
                    shutdown.cancel();
                    return Err(McpError::Startup {
                        server: name,
                        message: error.to_string(),
                    });
                }
            }
        }
    }

    connected.sort_by(|left, right| left.0.name.cmp(&right.0.name));
    let prompt_targets = connected
        .iter()
        .filter(|(config, _, init, _)| config.enable_prompts && supports_prompts(init))
        .map(|(config, client, _, _)| (config.clone(), client.clone()))
        .collect::<Vec<_>>();
    let mut prompts = Vec::new();
    let prompt_futures = prompt_targets.into_iter().map(|(config, client)| {
        let shutdown = shutdown.clone();
        async move {
            let result = client.list_prompts(config.tool_timeout, shutdown).await;
            (config.name, result)
        }
    });
    for (name, result) in futures_util::future::join_all(prompt_futures).await {
        match result {
            Ok(mut listed) => prompts.append(&mut listed),
            Err(error) => errors.push(format!("{name}: prompts: {error}")),
        }
    }
    let mut used = BTreeSet::new();
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let mut tool_defs = BTreeMap::new();
    let mut instructions = BTreeMap::new();
    for (config, client, init, defs) in connected {
        let mut count = 0;
        let mut raw_used = BTreeSet::new();
        let defs = if config.enable_tools {
            defs
        } else {
            Vec::new()
        };
        tool_defs.insert(config.name.clone(), defs.clone());
        for def in defs {
            if !raw_used.insert(def.name.clone()) {
                errors.push(format!(
                    "{}: duplicate raw tool name {}",
                    config.name, def.name
                ));
                continue;
            }
            let name = unique_tool_name(&config.name, &def.name, &mut used);
            match McpTool::new(
                name,
                client.clone(),
                def,
                config.tool_timeout,
                config.sandbox,
                config.on_demand,
            ) {
                Ok(tool) => {
                    tools.push(Arc::new(tool));
                    count += 1;
                }
                Err(error) => errors.push(format!("{}: {error}", config.name)),
            }
        }
        if config.enable_resources && supports_resources(&init) {
            let list_name = unique_tool_name(&config.name, "list_resources", &mut used);
            tools.push(Arc::new(McpResourceTool::new(
                list_name,
                client.clone(),
                ResourceAction::List,
                config.tool_timeout,
                config.sandbox,
            )));
            let read_name = unique_tool_name(&config.name, "read_resource", &mut used);
            tools.push(Arc::new(McpResourceTool::new(
                read_name,
                client.clone(),
                ResourceAction::Read,
                config.tool_timeout,
                config.sandbox,
            )));
            let subscribe_name = unique_tool_name(&config.name, "resource_subscription", &mut used);
            tools.push(Arc::new(McpResourceTool::new(
                subscribe_name,
                client.clone(),
                ResourceAction::Subscribe,
                config.tool_timeout,
                config.sandbox,
            )));
            count += 3;
        }
        if config.enable_prompts && supports_prompts(&init) {
            let prompt_name = unique_tool_name(&config.name, "prompt", &mut used);
            tools.push(Arc::new(McpPromptTool::new(
                prompt_name,
                client.clone(),
                config.tool_timeout,
                config.sandbox,
            )));
            count += 1;
        }
        if config.enable_instructions {
            if let Some(text) = init.instructions {
                if !text.is_empty() {
                    instructions.insert(
                        config.name.clone(),
                        truncate_bytes(&text, config.max_instruction_bytes),
                    );
                }
            }
        }
        if let Some(status) = statuses
            .iter_mut()
            .find(|status| status.name == config.name)
        {
            status.tools = count;
        }
    }
    Ok(Ready {
        clients,
        inits,
        tool_defs,
        tools,
        errors,
        instructions,
        prompts,
        statuses,
    })
}

#[allow(clippy::too_many_arguments)]
async fn supervise(
    mut configs: Vec<ServerConfig>,
    mut clients: BTreeMap<String, McpClient>,
    mut inits: BTreeMap<String, InitializeResult>,
    mut cached_tools: BTreeMap<String, Vec<crate::protocol::ToolDef>>,
    shared: ManagerShared,
    mut commands: async_mpsc::UnboundedReceiver<ManagerCommand>,
    command_tx: async_mpsc::UnboundedSender<ManagerCommand>,
    oauth: Arc<Mutex<BTreeMap<String, crate::oauth::OAuthFlow>>>,
    shutdown: CancellationToken,
    workspace: PathBuf,
    sandbox: Arc<dyn SandboxProvider>,
) {
    let mut watchers: BTreeMap<String, tokio::task::JoinHandle<()>> = BTreeMap::new();
    let mut reconnect_timers: BTreeMap<String, tokio::task::JoinHandle<()>> = BTreeMap::new();
    let mut unavailable: BTreeMap<String, (String, Option<String>, bool)> = BTreeMap::new();
    watch_clients(&clients, &mut watchers, &command_tx, &shutdown);
    loop {
        let command = tokio::select! {
            _ = shutdown.cancelled() => break,
            command = commands.recv() => match command {
                Some(command) => command,
                None => break,
            },
        };
        match command {
            ManagerCommand::Refresh => {
                publish(
                    &configs,
                    &clients,
                    &inits,
                    &mut cached_tools,
                    &shared,
                    &unavailable,
                )
                .await;
            }
            ManagerCommand::NotifyRootsChanged => {
                for client in clients.values() {
                    let _ = client.notify_roots_list_changed().await;
                }
            }
            ManagerCommand::Restart { server, reply } => {
                if let Some(timer) = reconnect_timers.remove(&server) {
                    timer.abort();
                }
                let result = reconnect(
                    &server,
                    &configs,
                    &mut clients,
                    &mut inits,
                    &mut cached_tools,
                    &mut watchers,
                    &mut unavailable,
                    &shared,
                    &command_tx,
                    &shutdown,
                    &workspace,
                    &sandbox,
                )
                .await;
                let _ = reply.send(result);
            }
            ManagerCommand::SetEnabled {
                server,
                enabled,
                reply,
            } => {
                if let Some(timer) = reconnect_timers.remove(&server) {
                    timer.abort();
                }
                let result = set_enabled(
                    &server,
                    enabled,
                    &mut configs,
                    &mut clients,
                    &mut inits,
                    &mut cached_tools,
                    &mut watchers,
                    &mut unavailable,
                    &shared,
                    &command_tx,
                    &shutdown,
                    &workspace,
                    &sandbox,
                )
                .await;
                let _ = reply.send(result);
            }
            ManagerCommand::Add { config, reply } => {
                let result = if configs.iter().any(|server| server.name == config.name) {
                    Err(format!("MCP server {} already exists", config.name))
                } else if let Err(error) = config.validate() {
                    Err(error.to_string())
                } else {
                    configs.push((*config).clone());
                    reconnect(
                        &config.name,
                        &configs,
                        &mut clients,
                        &mut inits,
                        &mut cached_tools,
                        &mut watchers,
                        &mut unavailable,
                        &shared,
                        &command_tx,
                        &shutdown,
                        &workspace,
                        &sandbox,
                    )
                    .await
                };
                let _ = reply.send(result);
            }
            ManagerCommand::Edit { config, reply } => {
                let result = match configs.iter_mut().find(|server| server.name == config.name) {
                    Some(slot) => {
                        if let Err(error) = config.validate() {
                            Err(error.to_string())
                        } else {
                            *slot = (*config).clone();
                            reconnect(
                                &config.name,
                                &configs,
                                &mut clients,
                                &mut inits,
                                &mut cached_tools,
                                &mut watchers,
                                &mut unavailable,
                                &shared,
                                &command_tx,
                                &shutdown,
                                &workspace,
                                &sandbox,
                            )
                            .await
                        }
                    }
                    None => Err(format!("MCP server {} does not exist", config.name)),
                };
                let _ = reply.send(result);
            }
            ManagerCommand::Remove { server, reply } => {
                if let Some(timer) = reconnect_timers.remove(&server) {
                    timer.abort();
                }
                let result =
                    if let Some(index) = configs.iter().position(|config| config.name == server) {
                        configs.remove(index);
                        unwatch(&mut watchers, &server);
                        if let Some(client) = clients.remove(&server) {
                            client.close().await;
                        }
                        inits.remove(&server);
                        cached_tools.remove(&server);
                        unavailable.remove(&server);
                        shared
                            .prompts
                            .write()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .retain(|prompt| prompt.server != server);
                        publish(
                            &configs,
                            &clients,
                            &inits,
                            &mut cached_tools,
                            &shared,
                            &unavailable,
                        )
                        .await;
                        Ok(())
                    } else {
                        Err(format!("MCP server {server} does not exist"))
                    };
                let _ = reply.send(result);
            }
            ManagerCommand::Probe { server, reply } => {
                let result = match configs.iter().find(|config| config.name == server) {
                    Some(config) => Ok(probe_server(
                        config,
                        &workspace,
                        &sandbox,
                        &shutdown,
                        &shared.elicitation,
                        &shared.sampling,
                        &shared.roots,
                    )
                    .await),
                    None => Err(format!("MCP server {server} does not exist")),
                };
                let _ = reply.send(result);
            }
            ManagerCommand::OAuthStart { server, reply } => {
                let extra_scopes = shared
                    .auth_scopes
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&server)
                    .cloned()
                    .unwrap_or_default();
                let result = match configs.iter().find(|config| config.name == server) {
                    Some(config) => start_oauth(config, &oauth, &command_tx, extra_scopes),
                    None => Err(format!("MCP server {server} does not exist")),
                };
                let _ = reply.send(result);
            }
            ManagerCommand::OAuthCancel { server, reply } => {
                let result = match oauth
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&server)
                {
                    Some(flow) => {
                        flow.cancel();
                        Ok(())
                    }
                    None => Err(format!("MCP server {server} has no OAuth attempt")),
                };
                let _ = reply.send(result);
            }
            ManagerCommand::OAuthAuthorized { server } => {
                if let Some(timer) = reconnect_timers.remove(&server) {
                    timer.abort();
                }
                let _ = reconnect(
                    &server,
                    &configs,
                    &mut clients,
                    &mut inits,
                    &mut cached_tools,
                    &mut watchers,
                    &mut unavailable,
                    &shared,
                    &command_tx,
                    &shutdown,
                    &workspace,
                    &sandbox,
                )
                .await;
            }
            ManagerCommand::Disconnected { server } => {
                if let Some(client) = clients.remove(&server) {
                    unwatch(&mut watchers, &server);
                    client.close().await;
                    inits.remove(&server);
                    cached_tools.remove(&server);
                    unavailable.insert(
                        server.clone(),
                        (
                            "MCP server disconnected; reconnecting".to_string(),
                            None,
                            false,
                        ),
                    );
                    publish(
                        &configs,
                        &clients,
                        &inits,
                        &mut cached_tools,
                        &shared,
                        &unavailable,
                    )
                    .await;
                    schedule_auto_reconnect(
                        &server,
                        0,
                        &configs,
                        &mut reconnect_timers,
                        &command_tx,
                        &shutdown,
                    );
                }
            }
            ManagerCommand::AutoReconnect { server, attempt } => {
                reconnect_timers.remove(&server);
                let should_reconnect = configs
                    .iter()
                    .find(|cfg| cfg.name == server)
                    .is_some_and(|cfg| cfg.enabled)
                    && !clients.contains_key(&server);
                if should_reconnect {
                    let _ = reconnect(
                        &server,
                        &configs,
                        &mut clients,
                        &mut inits,
                        &mut cached_tools,
                        &mut watchers,
                        &mut unavailable,
                        &shared,
                        &command_tx,
                        &shutdown,
                        &workspace,
                        &sandbox,
                    )
                    .await;
                    if !clients.contains_key(&server) {
                        schedule_auto_reconnect(
                            &server,
                            attempt.saturating_add(1),
                            &configs,
                            &mut reconnect_timers,
                            &command_tx,
                            &shutdown,
                        );
                    }
                }
            }
        }
    }
    for timer in reconnect_timers.into_values() {
        timer.abort();
    }
    for watcher in watchers.into_values() {
        watcher.abort();
    }
    for client in clients.values() {
        client.close().await;
    }
    oauth
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

fn watch_clients(
    clients: &BTreeMap<String, McpClient>,
    watchers: &mut BTreeMap<String, tokio::task::JoinHandle<()>>,
    command_tx: &async_mpsc::UnboundedSender<ManagerCommand>,
    shutdown: &CancellationToken,
) {
    for (name, client) in clients {
        if watchers.contains_key(name) {
            continue;
        }
        let mut receiver = client.subscribe_list_changed();
        let sender = command_tx.clone();
        let stop = shutdown.clone();
        let server_name = name.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    changed = receiver.recv() => match changed {
                        Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                            let _ = sender.send(ManagerCommand::Refresh);
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            let _ = sender.send(ManagerCommand::Disconnected {
                                server: server_name,
                            });
                            break;
                        }
                    }
                }
            }
        });
        watchers.insert(name.clone(), handle);
    }
}

fn schedule_auto_reconnect(
    server: &str,
    attempt: u32,
    configs: &[ServerConfig],
    timers: &mut BTreeMap<String, tokio::task::JoinHandle<()>>,
    command_tx: &async_mpsc::UnboundedSender<ManagerCommand>,
    shutdown: &CancellationToken,
) {
    let enabled = configs
        .iter()
        .find(|cfg| cfg.name == server)
        .is_some_and(|cfg| cfg.enabled);
    if !enabled {
        return;
    }
    if let Some(prev) = timers.remove(server) {
        prev.abort();
    }
    let delay = Duration::from_secs(1u64 << attempt.min(5));
    let sender = command_tx.clone();
    let stop = shutdown.clone();
    let name = server.to_string();
    let handle = tokio::spawn(async move {
        tokio::select! {
            _ = stop.cancelled() => {}
            () = tokio::time::sleep(delay) => {
                let _ = sender.send(ManagerCommand::AutoReconnect {
                    server: name,
                    attempt,
                });
            }
        }
    });
    timers.insert(server.to_string(), handle);
}

fn unwatch(watchers: &mut BTreeMap<String, tokio::task::JoinHandle<()>>, server: &str) {
    if let Some(watcher) = watchers.remove(server) {
        watcher.abort();
    }
}

#[allow(clippy::too_many_arguments)]
async fn reconnect(
    server: &str,
    configs: &[ServerConfig],
    clients: &mut BTreeMap<String, McpClient>,
    inits: &mut BTreeMap<String, InitializeResult>,
    cached_tools: &mut BTreeMap<String, Vec<crate::protocol::ToolDef>>,
    watchers: &mut BTreeMap<String, tokio::task::JoinHandle<()>>,
    unavailable: &mut BTreeMap<String, (String, Option<String>, bool)>,
    shared: &ManagerShared,
    command_tx: &async_mpsc::UnboundedSender<ManagerCommand>,
    shutdown: &CancellationToken,
    workspace: &Path,
    sandbox: &Arc<dyn SandboxProvider>,
) -> Result<(), String> {
    let Some(config) = configs.iter().find(|config| config.name == server).cloned() else {
        return Err(format!("MCP server {server} does not exist"));
    };
    unwatch(watchers, server);
    if let Some(client) = clients.remove(server) {
        client.close().await;
    }
    inits.remove(server);
    cached_tools.remove(server);
    unavailable.remove(server);
    if config.enabled {
        match connect_server(
            &config,
            workspace,
            shutdown.clone(),
            sandbox,
            &shared.elicitation,
            &shared.sampling,
            &shared.roots,
        )
        .await
        {
            Ok((client, init, tools)) => {
                cached_tools.insert(server.to_string(), tools);
                let listed = if config.enable_prompts && supports_prompts(&init) {
                    match client
                        .list_prompts(config.tool_timeout, shutdown.clone())
                        .await
                    {
                        Ok(listed) => Some(listed),
                        Err(error) => {
                            shared
                                .errors
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push(format!("{server}: prompts: {error}"));
                            None
                        }
                    }
                } else {
                    Some(Vec::new())
                };
                if let Some(listed) = listed {
                    let mut prompts = shared
                        .prompts
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    prompts.retain(|prompt| prompt.server != server);
                    prompts.extend(listed);
                }
                clients.insert(server.to_string(), client);
                inits.insert(server.to_string(), init);
            }
            Err(error) => {
                let needs_auth = matches!(error, McpError::Auth { .. });
                let code = Some(error.code().to_string());
                let message = aox_types::redact_secrets(&error.to_string());
                if needs_auth {
                    let scopes = crate::oauth::challenge_scopes(&message);
                    if !scopes.is_empty() {
                        shared
                            .auth_scopes
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .insert(server.to_string(), scopes);
                    }
                }
                unavailable.insert(server.to_string(), (message, code, needs_auth));
            }
        }
    }
    publish(configs, clients, inits, cached_tools, shared, unavailable).await;
    watch_clients(clients, watchers, command_tx, shutdown);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn set_enabled(
    server: &str,
    enabled: bool,
    configs: &mut [ServerConfig],
    clients: &mut BTreeMap<String, McpClient>,
    inits: &mut BTreeMap<String, InitializeResult>,
    cached_tools: &mut BTreeMap<String, Vec<crate::protocol::ToolDef>>,
    watchers: &mut BTreeMap<String, tokio::task::JoinHandle<()>>,
    unavailable: &mut BTreeMap<String, (String, Option<String>, bool)>,
    shared: &ManagerShared,
    command_tx: &async_mpsc::UnboundedSender<ManagerCommand>,
    shutdown: &CancellationToken,
    workspace: &Path,
    sandbox: &Arc<dyn SandboxProvider>,
) -> Result<(), String> {
    let Some(config) = configs.iter_mut().find(|config| config.name == server) else {
        return Err(format!("MCP server {server} does not exist"));
    };
    if config.enabled == enabled {
        return Ok(());
    }
    config.enabled = enabled;
    let config = config.clone();
    if enabled {
        return reconnect(
            server,
            configs,
            clients,
            inits,
            cached_tools,
            watchers,
            unavailable,
            shared,
            command_tx,
            shutdown,
            workspace,
            sandbox,
        )
        .await;
    }
    unwatch(watchers, server);
    if let Some(client) = clients.remove(server) {
        client.close().await;
    }
    inits.remove(server);
    cached_tools.remove(server);
    unavailable.remove(server);
    let _ = config;
    publish(configs, clients, inits, cached_tools, shared, unavailable).await;
    Ok(())
}

async fn publish(
    configs: &[ServerConfig],
    clients: &BTreeMap<String, McpClient>,
    inits: &BTreeMap<String, InitializeResult>,
    cached_tools: &mut BTreeMap<String, Vec<crate::protocol::ToolDef>>,
    shared: &ManagerShared,
    unavailable: &BTreeMap<String, (String, Option<String>, bool)>,
) {
    let previous = shared
        .snapshot
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .statuses
        .clone();
    let next = rebuild_tools(
        configs,
        clients,
        inits,
        cached_tools,
        &previous,
        unavailable,
    )
    .await;
    *shared
        .clients
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = clients.clone();
    *shared
        .instructions
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = instruction_map(configs, inits);
    *shared
        .errors
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next
        .statuses
        .iter()
        .filter_map(|status| status.error.clone())
        .collect();
    *shared
        .snapshot
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
}

fn instruction_map(
    configs: &[ServerConfig],
    inits: &BTreeMap<String, InitializeResult>,
) -> BTreeMap<String, String> {
    let mut instructions = BTreeMap::new();
    for config in configs {
        if !config.enabled || !config.enable_instructions {
            continue;
        }
        let Some(init) = inits.get(&config.name) else {
            continue;
        };
        if let Some(text) = &init.instructions {
            if !text.is_empty() {
                instructions.insert(
                    config.name.clone(),
                    truncate_bytes(text, config.max_instruction_bytes),
                );
            }
        }
    }
    instructions
}

async fn probe_server(
    config: &ServerConfig,
    workspace: &Path,
    sandbox: &Arc<dyn SandboxProvider>,
    shutdown: &CancellationToken,
    elicitation: &crate::client::ElicitationSlot,
    sampling: &crate::client::SamplingSlot,
    roots: &crate::client::RootsSlot,
) -> McpProbeView {
    let started = std::time::Instant::now();
    match connect_server(
        config,
        workspace,
        shutdown.clone(),
        sandbox,
        elicitation,
        sampling,
        roots,
    )
    .await
    {
        Ok((client, _init, tools)) => {
            let count = tools.len();
            let names = tools.into_iter().map(|tool| tool.name).take(100).collect();
            client.close().await;
            McpProbeView {
                server: config.name.clone(),
                ok: true,
                tools: names,
                tool_count: count,
                duration_ms: started.elapsed().as_millis() as u64,
                error: None,
            }
        }
        Err(error) => McpProbeView {
            server: config.name.clone(),
            ok: false,
            tools: Vec::new(),
            tool_count: 0,
            duration_ms: started.elapsed().as_millis() as u64,
            error: Some(aox_types::redact_secrets(&error.to_string())),
        },
    }
}

fn start_oauth(
    config: &ServerConfig,
    oauth_flows: &Arc<Mutex<BTreeMap<String, crate::oauth::OAuthFlow>>>,
    command_tx: &async_mpsc::UnboundedSender<ManagerCommand>,
    extra_scopes: Vec<String>,
) -> Result<OAuthAttemptView, String> {
    let Some(oauth) = config.oauth.clone() else {
        return Err(format!(
            "MCP server {} has no OAuth configuration",
            config.name
        ));
    };
    let url = config
        .url
        .clone()
        .ok_or_else(|| "OAuth requires an HTTP URL".to_string())?;
    let store = oauth
        .store_path
        .clone()
        .map(OAuthStore::new)
        .or_else(default_oauth_store)
        .ok_or_else(|| "no OAuth grant store is available".to_string())?;
    let flow = crate::oauth::start_flow(config.name.clone(), url, oauth, store, extra_scopes);
    let attempt = flow.current();
    let mut receiver = flow.attempt.clone();
    let server = config.name.clone();
    let sender = command_tx.clone();
    tokio::spawn(async move {
        loop {
            if receiver.changed().await.is_err() {
                break;
            }
            let phase = receiver.borrow().phase;
            if phase == OAuthPhase::Authorized {
                let _ = sender.send(ManagerCommand::OAuthAuthorized { server });
                break;
            }
            if phase.is_final() {
                break;
            }
        }
    });
    oauth_flows
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(config.name.clone(), flow);
    Ok(attempt)
}

async fn rebuild_tools(
    configs: &[ServerConfig],
    clients: &BTreeMap<String, McpClient>,
    inits: &BTreeMap<String, InitializeResult>,
    cached_tools: &mut BTreeMap<String, Vec<crate::protocol::ToolDef>>,
    previous: &[McpServerStatus],
    unavailable: &BTreeMap<String, (String, Option<String>, bool)>,
) -> ToolSnapshot {
    let mut ordered_configs = configs.to_vec();
    ordered_configs.sort_by(|left, right| left.name.cmp(&right.name));
    let mut used = BTreeSet::new();
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let mut statuses = Vec::new();
    for config in &ordered_configs {
        if !config.enabled {
            statuses.push(disabled_status(config));
            continue;
        }
        let Some(client) = clients.get(&config.name) else {
            statuses.push(match unavailable.get(&config.name) {
                Some((message, code, needs_auth)) => McpServerStatus {
                    name: config.name.clone(),
                    connected: false,
                    state: if *needs_auth {
                        McpServerState::NeedsAuth
                    } else {
                        McpServerState::Failed
                    },
                    tools: 0,
                    error: Some(message.clone()),
                    error_code: code.clone(),
                    sandbox: config.sandbox,
                    needs_auth: *needs_auth,
                    auth_url: None,
                },
                None => previous
                    .iter()
                    .find(|status| {
                        status.name == config.name && status.state != McpServerState::Connected
                    })
                    .cloned()
                    .unwrap_or_else(|| failed_status(config, "server is not connected")),
            });
            continue;
        };
        let (definitions, warning) = if config.enable_tools {
            match client
                .list_tools(config.tool_timeout, CancellationToken::new())
                .await
            {
                Ok(defs) => {
                    cached_tools.insert(config.name.clone(), defs.clone());
                    (defs, None)
                }
                Err(error) => {
                    let prior = cached_tools.get(&config.name).cloned().unwrap_or_default();
                    let warning = format!(
                        "{}: tools/list failed (retaining cached tools): {}",
                        config.name,
                        aox_types::redact_secrets(&error.to_string())
                    );
                    (prior, Some(warning))
                }
            }
        } else {
            (Vec::new(), None)
        };
        let mut count = 0;
        let mut raw_used = BTreeSet::new();
        for definition in definitions {
            if !raw_used.insert(definition.name.clone()) {
                continue;
            }
            let name = unique_tool_name(&config.name, &definition.name, &mut used);
            if let Ok(tool) = McpTool::new(
                name,
                client.clone(),
                definition,
                config.tool_timeout,
                config.sandbox,
                config.on_demand,
            ) {
                tools.push(Arc::new(tool));
                count += 1;
            }
        }
        if config.enable_resources && inits.get(&config.name).is_some_and(supports_resources) {
            let list_name = unique_tool_name(&config.name, "list_resources", &mut used);
            tools.push(Arc::new(McpResourceTool::new(
                list_name,
                client.clone(),
                ResourceAction::List,
                config.tool_timeout,
                config.sandbox,
            )));
            let read_name = unique_tool_name(&config.name, "read_resource", &mut used);
            tools.push(Arc::new(McpResourceTool::new(
                read_name,
                client.clone(),
                ResourceAction::Read,
                config.tool_timeout,
                config.sandbox,
            )));
            let subscribe_name = unique_tool_name(&config.name, "resource_subscription", &mut used);
            tools.push(Arc::new(McpResourceTool::new(
                subscribe_name,
                client.clone(),
                ResourceAction::Subscribe,
                config.tool_timeout,
                config.sandbox,
            )));
            count += 3;
        }
        if config.enable_prompts && inits.get(&config.name).is_some_and(supports_prompts) {
            let prompt_name = unique_tool_name(&config.name, "prompt", &mut used);
            tools.push(Arc::new(McpPromptTool::new(
                prompt_name,
                client.clone(),
                config.tool_timeout,
                config.sandbox,
            )));
            count += 1;
        }
        statuses.push(McpServerStatus {
            name: config.name.clone(),
            connected: true,
            state: McpServerState::Connected,
            tools: count,
            error: warning,
            error_code: None,
            sandbox: config.sandbox,
            needs_auth: false,
            auth_url: None,
        });
    }
    ToolSnapshot { tools, statuses }
}

fn supports_resources(init: &InitializeResult) -> bool {
    init.capabilities
        .get("resources")
        .is_some_and(|value| !value.is_null())
}

fn supports_prompts(init: &InitializeResult) -> bool {
    init.capabilities
        .get("prompts")
        .is_some_and(|value| !value.is_null())
}

fn truncate_bytes(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    format!("{}\n[truncated]", &text[..end])
}

impl std::fmt::Debug for McpManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let snapshot = self
            .inner
            .snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let clients = self
            .inner
            .clients
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        formatter
            .debug_struct("McpManager")
            .field("statuses", &snapshot.statuses)
            .field("tools", &snapshot.tools.len())
            .field("clients", &clients.len())
            .finish()
    }
}
