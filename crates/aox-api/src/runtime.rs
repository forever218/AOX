//! Runtime composition.
//!
//! One builder assembles the agent-side runtime for every frontend. Capability
//! providers are typed slots with production defaults: a host replaces a slot
//! instead of rebuilding the assembly or using a global.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aox_agent::Agent;
use aox_compact::{CompactionProvider, StandardCompaction};
use aox_llm::LlmAdapter;
use aox_mcp::McpManager;
use aox_memory::{LocalMemory, MemoryProvider};
use aox_policy::{ApprovalPolicy, ApprovalService, PolicyEngine};
use aox_prompt::{ContextSource, PromptProvider, StandardPrompt};
use aox_sandbox::SandboxProvider;
use aox_skills::{SkillForkFuture, SkillForkRequest, SkillForker, SkillRegistry, SkillTool};
use aox_tools::ToolRegistry;
use aox_tools_builtin::{register_builtins, MemoryRecallTool, MemoryWriteTool};

use crate::{
    agent_config, local_rules, provider_adapter, CoreError, CoreSettings, ProjectContextSource,
    SessionContextSource,
};

/// Resolves the project root for a new session. The resolved root is written
/// into the session header, and every later assembly uses that recorded root;
/// an existing session is never re-rooted. This keeps the log, policy, tools,
/// MCP/LSP/skills, and memory on one workspace.
pub trait WorkspaceProvider: Send + Sync {
    fn project_root(&self, requested: &Path) -> PathBuf;
}

/// The default: the requested workspace is the project root.
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionWorkspace;

impl WorkspaceProvider for SessionWorkspace {
    fn project_root(&self, requested: &Path) -> PathBuf {
        requested.to_path_buf()
    }
}

/// The capability providers a runtime is assembled from.
#[derive(Clone)]
pub struct RuntimeProviders {
    pub sandbox: Arc<dyn SandboxProvider>,
    pub compaction: Arc<dyn CompactionProvider>,
    pub memory: Arc<dyn MemoryProvider>,
    pub prompt: Arc<dyn PromptProvider>,
    pub workspace: Arc<dyn WorkspaceProvider>,
    /// A host-supplied adapter. When absent, the settings build one.
    pub adapter: Option<Arc<dyn LlmAdapter>>,
}

impl Default for RuntimeProviders {
    fn default() -> Self {
        Self {
            sandbox: aox_sandbox::default_provider(),
            compaction: Arc::new(StandardCompaction),
            memory: Arc::new(LocalMemory),
            prompt: Arc::new(StandardPrompt),
            workspace: Arc::new(SessionWorkspace),
            adapter: None,
        }
    }
}

/// Assembles an [`Agent`] and its managers from settings and providers.
#[derive(Clone, Default)]
pub struct RuntimeBuilder {
    providers: RuntimeProviders,
    profile: Option<String>,
}

impl RuntimeBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_sandbox(mut self, sandbox: Arc<dyn SandboxProvider>) -> Self {
        self.providers.sandbox = sandbox;
        self
    }

    #[must_use]
    pub fn with_compaction(mut self, compaction: Arc<dyn CompactionProvider>) -> Self {
        self.providers.compaction = compaction;
        self
    }

    #[must_use]
    pub fn with_memory(mut self, memory: Arc<dyn MemoryProvider>) -> Self {
        self.providers.memory = memory;
        self
    }

    #[must_use]
    pub fn with_prompt(mut self, prompt: Arc<dyn PromptProvider>) -> Self {
        self.providers.prompt = prompt;
        self
    }

    #[must_use]
    pub fn with_workspace(mut self, workspace: Arc<dyn WorkspaceProvider>) -> Self {
        self.providers.workspace = workspace;
        self
    }

    #[must_use]
    pub fn with_adapter(mut self, adapter: Arc<dyn LlmAdapter>) -> Self {
        self.providers.adapter = Some(adapter);
        self
    }

    /// Selects a named profile for this assembly, overriding the settings
    /// selection. Unknown names or patch ids fail closed.
    #[must_use]
    pub fn with_profile(mut self, profile: impl Into<String>) -> Self {
        self.profile = Some(profile.into());
        self
    }

    pub(crate) fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    pub(crate) fn workspace_root(&self, requested: &Path) -> PathBuf {
        self.providers.workspace.project_root(requested)
    }

    pub(crate) fn resolve_adapter(
        &self,
        settings: &CoreSettings,
    ) -> Result<Arc<dyn LlmAdapter>, CoreError> {
        match &self.providers.adapter {
            Some(adapter) => Ok(adapter.clone()),
            None => provider_adapter(settings),
        }
    }

    pub fn build(&self, settings: &CoreSettings, start_mcp: bool) -> Result<Runtime, CoreError> {
        let mut settings = settings.clone();
        settings.workspace = self.providers.workspace.project_root(&settings.workspace);
        let requested = self.profile.clone().or_else(|| settings.profile.clone());
        crate::profiles::apply_profile(&mut settings, requested.as_deref())?;
        let settings = &settings;
        let workspace = settings.workspace.clone();
        let adapter = self.resolve_adapter(settings)?;
        self.build_with_adapter(settings, &workspace, start_mcp, adapter)
    }

    /// Assembles against an already-resolved root. The session open path
    /// resolves a new session's cwd through the workspace provider before the
    /// header is written, so the log and the assembly name the same root.
    pub(crate) fn build_with_adapter(
        &self,
        settings: &CoreSettings,
        root: &Path,
        start_mcp: bool,
        adapter: Arc<dyn LlmAdapter>,
    ) -> Result<Runtime, CoreError> {
        let workspace = root.to_path_buf();
        let mut registry = ToolRegistry::new();
        register_builtins(&mut registry, self.providers.sandbox.clone());
        if settings.web.enabled {
            let config = aox_tools_builtin::WebConfig {
                allowed_hosts: settings.web.allowed_hosts.clone(),
                max_bytes: settings.web.max_bytes,
                search_endpoint: settings.web.search_endpoint.clone(),
                search_api_key_env: settings.web.search_api_key_env.clone(),
                request_timeout_ms: settings.web.request_timeout_ms,
            };
            registry.register(Arc::new(aox_tools_builtin::WebFetchTool::new(
                config.clone(),
            )));
            if config.search_endpoint.is_some() {
                registry.register(Arc::new(aox_tools_builtin::WebSearchTool::new(config)));
            }
        }
        if settings.trust_project {
            registry.register(Arc::new(MemoryWriteTool));
            registry.register(Arc::new(MemoryRecallTool));
        }
        let mcp = if start_mcp && !settings.mcp_servers.is_empty() {
            let manager = McpManager::start_with_sandbox_and_session(
                &settings.mcp_servers,
                &workspace,
                self.providers.sandbox.clone(),
                settings.session_id,
            )
            .map_err(|error| CoreError::Config(format!("MCP startup failed: {error}")))?;
            let tools = manager.tools();
            // A large MCP catalog stays out of the request schema until the
            // model searches it, matching the deferred-tool budget.
            let defer = tools.len() > 20;
            for tool in tools {
                if defer {
                    registry.register_deferred(tool);
                } else {
                    registry.register(tool);
                }
            }
            Some(manager)
        } else {
            None
        };
        let rules = local_rules(settings)?;
        let policy = PolicyEngine::new(settings.permission_mode, rules, workspace.clone());
        let approval = ApprovalService::new(ApprovalPolicy::Ask, None);
        if let Some(team) = &settings.team {
            registry.register(Arc::new(aox_team::TeamTool::new(team.clone(), "parent")));
        }
        if !settings.lsp_servers.is_empty() {
            let manager = aox_lsp::LspManager::new(settings.lsp_servers.clone(), workspace.clone())
                .map_err(|error| CoreError::Config(format!("LSP configuration: {error}")))?;
            registry.register(Arc::new(aox_lsp::LspTool::new(Arc::new(manager))));
        }
        let mut effective = settings.clone();
        effective.workspace = workspace.clone();
        let config = agent_config(&effective);
        let skills = Arc::new(
            SkillRegistry::discover_selected(
                &workspace,
                settings.trust_project,
                &settings.plugin_skill_roots,
                settings.profile_selection.skills.as_deref(),
            )
            .map_err(CoreError::Config)?,
        );
        let skill_forks = Arc::new(SkillForkSlot::default());
        if !skills.is_empty() {
            registry.register(Arc::new(
                SkillTool::new(skills.clone()).with_forker(skill_forks.clone()),
            ));
        }
        let specs = registry.all_specs();
        let admission = specs.iter().any(|spec| spec.deferred).then(|| {
            let admission = Arc::new(aox_tools::ToolAdmission::new());
            let deferred = specs
                .iter()
                .filter(|spec| spec.deferred)
                .map(|spec| spec.schema.name.clone())
                .collect::<Vec<_>>();
            registry.register(Arc::new(aox_tools::ToolSearchTool::new(
                specs,
                admission.clone(),
            )));
            registry.register(Arc::new(aox_tools::LoadToolsTool::new(
                deferred,
                admission.clone(),
            )));
            admission
        });
        let project_source = settings.trust_project.then(|| ProjectContextSource {
            workspace: workspace.clone(),
            memory: self.providers.memory.clone(),
        });
        let context_source = SessionContextSource {
            project: project_source,
            skills: skills.clone(),
            mcp: mcp.clone(),
            plugin_sections: settings.plugin_prompt_sections.clone(),
        };
        let mut agent = Agent::new(adapter.clone(), registry, Arc::new(policy), config)
            .with_approval(Arc::new(approval))
            .with_context_source(Arc::new(context_source) as Arc<dyn ContextSource>)
            .with_context_providers(self.providers.prompt.context_registry())
            .with_compaction_provider(self.providers.compaction.clone())
            .with_memory_provider(self.providers.memory.clone())
            .with_prompt_provider(self.providers.prompt.clone())
            .with_skill_activator(Arc::new(SkillActivation {
                registry: skills.clone(),
            }));
        if let Some(admission) = admission {
            agent = agent.with_tool_admission(admission);
        }
        Ok(Runtime {
            agent,
            mcp,
            adapter,
            workspace,
            skills,
            skill_forks,
            providers: self.providers.clone(),
        })
    }
}

/// Late-bound runner for `context: fork` skills. The session open path builds
/// the subagent provider after the agent exists, so the tool holds this slot
/// until the provider is ready. Without a provider, forked skills fail closed.
#[derive(Default)]
pub struct SkillForkSlot {
    inner: Mutex<Option<Arc<dyn SkillForker>>>,
}

impl SkillForkSlot {
    pub fn set(&self, forker: Arc<dyn SkillForker>) {
        *self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(forker);
    }

    #[must_use]
    pub fn is_set(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }
}

impl SkillForker for SkillForkSlot {
    fn run<'a>(&'a self, request: SkillForkRequest) -> SkillForkFuture<'a> {
        let forker = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Box::pin(async move {
            match forker {
                Some(forker) => forker.run(request).await,
                None => Err("subagents are unavailable".to_string()),
            }
        })
    }
}

/// Bridges the shared skill registry into the agent's file-operation path
/// activation hook.
struct SkillActivation {
    registry: Arc<SkillRegistry>,
}

impl aox_agent::SkillPathActivator for SkillActivation {
    fn activate_for_paths(&self, paths: &[PathBuf]) -> Vec<String> {
        self.registry.activate_for_paths(paths)
    }
}

/// One assembled runtime.
pub struct Runtime {
    pub agent: Agent,
    pub mcp: Option<McpManager>,
    pub adapter: Arc<dyn LlmAdapter>,
    pub workspace: PathBuf,
    pub skills: Arc<SkillRegistry>,
    pub skill_forks: Arc<SkillForkSlot>,
    pub providers: RuntimeProviders,
}

impl Runtime {
    #[must_use]
    pub fn sandbox_available(&self) -> bool {
        self.providers.sandbox.available()
    }
}
