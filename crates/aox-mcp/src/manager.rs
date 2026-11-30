use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use aox_sandbox::{default_provider, SandboxMode, SandboxProvider};
use aox_tools::Tool;
use aox_types::SessionId;
use tokio::sync::broadcast;
use tokio::sync::mpsc as async_mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::client::{McpClient, McpError};
use crate::config::ServerConfig;
use crate::protocol::InitializeResult;
use crate::tool::{unique_tool_name, McpPromptTool, McpResourceTool, McpTool, ResourceAction};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpServerStatus {
    pub name: String,
    pub connected: bool,
    pub tools: usize,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub sandbox: Option<SandboxMode>,
}

#[derive(Clone)]
pub struct McpManager {
    inner: Arc<ManagerInner>,
}

struct ManagerInner {
    clients: BTreeMap<String, McpClient>,
    snapshot: Arc<RwLock<ToolSnapshot>>,
    errors: Vec<String>,
    instructions: BTreeMap<String, String>,
    refresh_tx: async_mpsc::UnboundedSender<()>,
    shutdown: CancellationToken,
    thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct ToolSnapshot {
    tools: Vec<Arc<dyn Tool>>,
    statuses: Vec<McpServerStatus>,
}

struct Ready {
    clients: BTreeMap<String, McpClient>,
    inits: BTreeMap<String, InitializeResult>,
    tools: Vec<Arc<dyn Tool>>,
    errors: Vec<String>,
    instructions: BTreeMap<String, String>,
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
        if servers.is_empty() {
            let (refresh_tx, _) = async_mpsc::unbounded_channel();
            return Ok(Self {
                inner: Arc::new(ManagerInner {
                    clients: BTreeMap::new(),
                    snapshot: Arc::new(RwLock::new(ToolSnapshot::default())),
                    errors: Vec::new(),
                    instructions: BTreeMap::new(),
                    refresh_tx,
                    shutdown: CancellationToken::new(),
                    thread: Mutex::new(None),
                }),
            });
        }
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
        let snapshot = Arc::new(RwLock::new(ToolSnapshot::default()));
        let thread_snapshot = snapshot.clone();
        let (refresh_tx, refresh_rx) = async_mpsc::unbounded_channel();
        let thread_configs = configs.clone();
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
                        configs,
                        workspace,
                        thread_shutdown.clone(),
                        thread_sandbox.clone(),
                    )
                    .await;
                    let clients = ready
                        .as_ref()
                        .map(|ready| ready.clients.clone())
                        .unwrap_or_default();
                    let inits = ready
                        .as_ref()
                        .map(|ready| ready.inits.clone())
                        .unwrap_or_default();
                    if let Ok(ready) = &ready {
                        let mut slot = thread_snapshot
                            .write()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        slot.tools = ready.tools.clone();
                        slot.statuses = ready.statuses.clone();
                    }
                    let failed = ready.is_err();
                    let _ = ready_tx.send(ready);
                    if failed {
                        return;
                    }
                    refresh_loop(
                        thread_configs,
                        clients,
                        inits,
                        thread_snapshot.clone(),
                        refresh_rx,
                        thread_shutdown.clone(),
                    )
                    .await;
                });
            })
            .map_err(|error| McpError::Startup {
                server: "mcp".to_string(),
                message: error.to_string(),
            })?;

        let ready = match ready_rx.recv_timeout(startup_budget) {
            Ok(ready) => ready?,
            Err(error) => {
                shutdown.cancel();
                let _ = thread.join();
                return Err(McpError::Startup {
                    server: "mcp".to_string(),
                    message: format!("MCP startup timed out: {error}"),
                });
            }
        };
        let Ready {
            clients,
            errors,
            instructions,
            ..
        } = ready;
        Ok(Self {
            inner: Arc::new(ManagerInner {
                clients,
                snapshot,
                errors,
                instructions,
                refresh_tx,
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
        let _ = self.inner.refresh_tx.send(());
    }

    #[must_use]
    pub fn client(&self, server: &str) -> Option<McpClient> {
        self.inner.clients.get(server).cloned()
    }

    #[must_use]
    pub fn errors(&self) -> Vec<String> {
        self.inner.errors.clone()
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

    #[must_use]
    pub fn instructions(&self) -> Vec<(String, String)> {
        self.inner
            .instructions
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

async fn start_servers(
    configs: Vec<ServerConfig>,
    workspace: PathBuf,
    shutdown: CancellationToken,
    sandbox: Arc<dyn SandboxProvider>,
) -> Result<Ready, McpError> {
    let mut set = JoinSet::new();
    for config in configs {
        let workspace = workspace.clone();
        let shutdown = shutdown.clone();
        let sandbox = sandbox.clone();
        set.spawn(async move {
            let name = config.name.clone();
            let result = McpClient::connect(&config, &workspace, shutdown, &sandbox).await;
            (config, name, result)
        });
    }
    let mut clients = BTreeMap::new();
    let mut inits = BTreeMap::new();
    let mut errors = Vec::new();
    let mut statuses = Vec::new();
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
                    tools: tools.len(),
                    error: None,
                    error_code: None,
                    sandbox: config.sandbox,
                });
                connected.push((config, client, init, tools));
            }
            Err(error) => {
                errors.push(format!("{name}: {error}"));
                statuses.push(McpServerStatus {
                    name: name.clone(),
                    connected: false,
                    tools: 0,
                    error: Some(error.to_string()),
                    error_code: Some(error.code().to_string()),
                    sandbox: config.sandbox,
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

    let mut used = BTreeSet::new();
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let mut instructions = BTreeMap::new();
    for (config, client, init, defs) in connected {
        let mut count = 0;
        let mut raw_used = BTreeSet::new();
        let defs = if config.enable_tools {
            defs
        } else {
            Vec::new()
        };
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
        tools,
        errors,
        instructions,
        statuses,
    })
}

async fn refresh_loop(
    configs: Vec<ServerConfig>,
    clients: BTreeMap<String, McpClient>,
    inits: BTreeMap<String, InitializeResult>,
    snapshot: Arc<RwLock<ToolSnapshot>>,
    mut refresh_rx: async_mpsc::UnboundedReceiver<()>,
    shutdown: CancellationToken,
) {
    let (change_tx, mut change_rx) = async_mpsc::channel(1);
    let mut watchers = Vec::new();
    for client in clients.values() {
        let mut receiver = client.subscribe_list_changed();
        let sender = change_tx.clone();
        let stop = shutdown.clone();
        watchers.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    changed = receiver.recv() => match changed {
                        Ok(()) => {
                            // One pending rebuild is enough; a flood coalesces.
                            let _ = sender.try_send(());
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let _ = sender.try_send(());
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }));
    }
    drop(change_tx);
    loop {
        let refresh = tokio::select! {
            _ = shutdown.cancelled() => break,
            refresh = refresh_rx.recv() => match refresh {
                Some(()) => true,
                None => break,
            },
            changed = change_rx.recv() => match changed {
                Some(()) => true,
                None => break,
            },
        };
        if refresh {
            let previous = snapshot
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .statuses
                .clone();
            let next = rebuild_tools(&configs, &clients, &inits, &previous).await;
            *snapshot
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
        }
    }
    for watcher in watchers {
        watcher.abort();
    }
    for client in clients.values() {
        client.close().await;
    }
}

async fn rebuild_tools(
    configs: &[ServerConfig],
    clients: &BTreeMap<String, McpClient>,
    inits: &BTreeMap<String, InitializeResult>,
    previous: &[McpServerStatus],
) -> ToolSnapshot {
    let mut used = BTreeSet::new();
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let mut statuses = Vec::new();
    for config in configs {
        let Some(client) = clients.get(&config.name) else {
            statuses.push(
                previous
                    .iter()
                    .find(|status| status.name == config.name)
                    .cloned()
                    .unwrap_or(McpServerStatus {
                        name: config.name.clone(),
                        connected: false,
                        tools: 0,
                        error: Some("server is not connected".to_string()),
                        error_code: None,
                        sandbox: config.sandbox,
                    }),
            );
            continue;
        };
        let definitions = if config.enable_tools {
            client
                .list_tools(config.tool_timeout, CancellationToken::new())
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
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
            tools: count,
            error: None,
            error_code: None,
            sandbox: config.sandbox,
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
        formatter
            .debug_struct("McpManager")
            .field("statuses", &snapshot.statuses)
            .field("tools", &snapshot.tools.len())
            .field("clients", &self.inner.clients.len())
            .finish()
    }
}
