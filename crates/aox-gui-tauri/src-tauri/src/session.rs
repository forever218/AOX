use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use aox_api::{
    ApprovalId, ApprovalOutcome, CoreEvent, CoreHandle, CoreSettings, Message, MessageId,
    ModelSelection, PermissionMode, ProviderCatalogView, ProviderTestView, QuestionOutcome,
    SecretString, SelectionScope, SessionId, SettingValue, SettingsView, StreamDelta, ToolCallId,
};
use aox_ui::{SubmitPriority, UiController, UiIntent};

use crate::events::{EventSink, GuiEvent, GuiSnapshot, SubagentView};

pub(crate) enum ActorCommand {
    Snapshot(SyncSender<Result<GuiSnapshot, String>>),
    Submit {
        message: Message,
        priority: SubmitPriority,
        reply: SyncSender<Result<(), String>>,
    },
    Cancel(SyncSender<Result<(), String>>),
    Approve {
        id: ApprovalId,
        outcome: ApprovalOutcome,
        reply: SyncSender<Result<(), String>>,
    },
    Answer {
        call: ToolCallId,
        outcome: QuestionOutcome,
        reply: SyncSender<Result<(), String>>,
    },
    SelectModel {
        selection: ModelSelection,
        scope: SelectionScope,
        reply: SyncSender<Result<(), String>>,
    },
    Rewind(SyncSender<Result<usize, String>>),
    Compact(SyncSender<Result<(), String>>),
    EditQueued {
        id: MessageId,
        text: String,
        reply: SyncSender<Result<(), String>>,
    },
    RemoveQueued {
        id: MessageId,
        reply: SyncSender<Result<(), String>>,
    },
    StopTask {
        id: SessionId,
        reply: SyncSender<Result<bool, String>>,
    },
    ContinueInterrupted(SyncSender<Result<Option<String>, String>>),
    Diagnostics(SyncSender<Result<String, String>>),
    SetWorkingDirectory {
        path: String,
        reply: SyncSender<Result<String, String>>,
    },
    SetAdditionalDirectories {
        roots: Vec<String>,
        reply: SyncSender<Result<Vec<String>, String>>,
    },
    SetCredential {
        provider: String,
        secret: String,
        reply: SyncSender<Result<(), String>>,
    },
    ClearCredential {
        provider: String,
        reply: SyncSender<Result<(), String>>,
    },
    TestProvider {
        provider: String,
        reply: SyncSender<Result<ProviderTestView, String>>,
    },
    ReloadCatalog(SyncSender<Result<Option<ProviderCatalogView>, String>>),
    LeavePlanMode(SyncSender<Result<PermissionMode, String>>),
    JobsList(SyncSender<Result<Vec<aox_api::JobView>, String>>),
    JobKill {
        id: aox_api::JobId,
        reply: SyncSender<Result<(), String>>,
    },
    SchedulesList(SyncSender<Result<Vec<aox_api::ScheduleView>, String>>),
    ScheduleSetActive {
        id: aox_api::ScheduleId,
        active: bool,
        reply: SyncSender<Result<aox_api::ScheduleView, String>>,
    },
    ScheduleRunNow {
        id: aox_api::ScheduleId,
        reply: SyncSender<Result<aox_api::ScheduleView, String>>,
    },
    ScheduleDelete {
        id: aox_api::ScheduleId,
        reply: SyncSender<Result<(), String>>,
    },
    ScheduleCreate {
        title: String,
        prompt: String,
        after_seconds: Option<u64>,
        every_seconds: Option<u64>,
        reply: SyncSender<Result<aox_api::ScheduleView, String>>,
    },
    McpList(SyncSender<Result<Vec<aox_api::McpServerView>, String>>),
    McpSetEnabled {
        name: String,
        enabled: bool,
        reply: SyncSender<Result<(), String>>,
    },
    McpRestart {
        name: String,
        reply: SyncSender<Result<(), String>>,
    },
    McpBeginOAuth {
        name: String,
        reply: SyncSender<Result<crate::events::McpOAuthView, String>>,
    },
    McpCancelOAuth {
        name: String,
        reply: SyncSender<Result<(), String>>,
    },
    GoalCommand {
        command: aox_api::GoalCommand,
        reply: SyncSender<Result<Option<aox_api::GoalView>, String>>,
    },
    SetGoalRoundDriver {
        enabled: bool,
        reply: SyncSender<Result<(), String>>,
    },
    ProviderAdd {
        id: String,
        kind: String,
        display_name: Option<String>,
        base_url: Option<String>,
        credential: Option<String>,
        model_key: String,
        model: String,
        make_default: bool,
        reply: SyncSender<Result<(), String>>,
    },
    ProviderRemove {
        id: String,
        reply: SyncSender<Result<(), String>>,
    },
    ModelUpdate {
        provider: String,
        key: String,
        model: String,
        display_name: Option<String>,
        context_window: Option<u64>,
        max_output_tokens: Option<u32>,
        reply: SyncSender<Result<(), String>>,
    },
    PluginConfigure {
        id: String,
        values: std::collections::BTreeMap<String, String>,
        reply: SyncSender<Result<(), String>>,
    },
    PluginMarketSearch {
        query: String,
        reply: SyncSender<Result<Vec<aox_api::MarketPluginView>, String>>,
    },
    PluginMarketInstall {
        id: String,
        version: String,
        reply: SyncSender<Result<Vec<aox_api::PluginView>, String>>,
    },
    PluginMarketRollback {
        id: String,
        reply: SyncSender<Result<aox_api::PluginView, String>>,
    },
    PermissionRules(SyncSender<Result<Vec<aox_api::PermissionRuleView>, String>>),
    AddPermissionRule {
        behavior: aox_types::PermissionBehavior,
        text: String,
        reply: SyncSender<Result<(), String>>,
    },
    RemovePermissionRule {
        text: String,
        reply: SyncSender<Result<bool, String>>,
    },
    SetPermission {
        mode: PermissionMode,
        acknowledged: bool,
        reply: SyncSender<Result<SettingsView, String>>,
    },
    UpdateSetting {
        key: String,
        value: SettingValue,
        reply: SyncSender<Result<SettingsView, String>>,
    },
    Settings(SyncSender<Result<SettingsView, String>>),
    SaveAgentDefaults(SyncSender<Result<(), String>>),
    Shutdown(SyncSender<()>),
}

pub(crate) struct SessionHandle {
    tx: Sender<ActorCommand>,
    join: Option<JoinHandle<()>>,
    #[allow(dead_code)]
    project: PathBuf,
}

impl SessionHandle {
    fn request<T>(
        &self,
        build: impl FnOnce(SyncSender<Result<T, String>>) -> ActorCommand,
    ) -> Result<T, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx
            .send(build(tx))
            .map_err(|_| "the session actor is closed".to_string())?;
        rx.recv_timeout(Duration::from_secs(30))
            .map_err(|_| "the session actor did not answer".to_string())?
    }

    pub(crate) fn snapshot(&self) -> Result<GuiSnapshot, String> {
        self.request(ActorCommand::Snapshot)
    }

    pub(crate) fn submit(&self, message: Message, priority: SubmitPriority) -> Result<(), String> {
        self.request(|reply| ActorCommand::Submit {
            message,
            priority,
            reply,
        })
    }

    pub(crate) fn cancel(&self) -> Result<(), String> {
        self.request(ActorCommand::Cancel)
    }

    pub(crate) fn approve(&self, id: ApprovalId, outcome: ApprovalOutcome) -> Result<(), String> {
        self.request(|reply| ActorCommand::Approve { id, outcome, reply })
    }

    pub(crate) fn answer(&self, call: ToolCallId, outcome: QuestionOutcome) -> Result<(), String> {
        self.request(|reply| ActorCommand::Answer {
            call,
            outcome,
            reply,
        })
    }

    pub(crate) fn select_model(
        &self,
        selection: ModelSelection,
        scope: SelectionScope,
    ) -> Result<(), String> {
        self.request(|reply| ActorCommand::SelectModel {
            selection,
            scope,
            reply,
        })
    }

    pub(crate) fn set_permission(
        &self,
        mode: PermissionMode,
        acknowledged: bool,
    ) -> Result<SettingsView, String> {
        self.request(|reply| ActorCommand::SetPermission {
            mode,
            acknowledged,
            reply,
        })
    }

    pub(crate) fn update_setting(
        &self,
        key: String,
        value: SettingValue,
    ) -> Result<SettingsView, String> {
        self.request(|reply| ActorCommand::UpdateSetting { key, value, reply })
    }

    pub(crate) fn settings(&self) -> Result<SettingsView, String> {
        self.request(ActorCommand::Settings)
    }

    pub(crate) fn save_agent_defaults(&self) -> Result<(), String> {
        self.request(ActorCommand::SaveAgentDefaults)
    }

    pub(crate) fn rewind(&self) -> Result<usize, String> {
        self.request(ActorCommand::Rewind)
    }

    pub(crate) fn compact(&self) -> Result<(), String> {
        self.request(ActorCommand::Compact)
    }

    pub(crate) fn edit_queued(&self, id: MessageId, text: String) -> Result<(), String> {
        self.request(|reply| ActorCommand::EditQueued { id, text, reply })
    }

    pub(crate) fn remove_queued(&self, id: MessageId) -> Result<(), String> {
        self.request(|reply| ActorCommand::RemoveQueued { id, reply })
    }

    pub(crate) fn stop_task(&self, id: SessionId) -> Result<bool, String> {
        self.request(|reply| ActorCommand::StopTask { id, reply })
    }

    pub(crate) fn continue_interrupted(&self) -> Result<Option<String>, String> {
        self.request(ActorCommand::ContinueInterrupted)
    }

    pub(crate) fn export_diagnostics(&self) -> Result<String, String> {
        self.request(ActorCommand::Diagnostics)
    }

    pub(crate) fn set_working_directory(&self, path: String) -> Result<String, String> {
        self.request(|reply| ActorCommand::SetWorkingDirectory { path, reply })
    }

    pub(crate) fn set_additional_directories(
        &self,
        roots: Vec<String>,
    ) -> Result<Vec<String>, String> {
        self.request(|reply| ActorCommand::SetAdditionalDirectories { roots, reply })
    }

    pub(crate) fn set_credential(&self, provider: String, secret: String) -> Result<(), String> {
        self.request(|reply| ActorCommand::SetCredential {
            provider,
            secret,
            reply,
        })
    }

    pub(crate) fn clear_credential(&self, provider: String) -> Result<(), String> {
        self.request(|reply| ActorCommand::ClearCredential { provider, reply })
    }

    pub(crate) fn test_provider(&self, provider: String) -> Result<ProviderTestView, String> {
        self.request(|reply| ActorCommand::TestProvider { provider, reply })
    }

    pub(crate) fn reload_catalog(&self) -> Result<Option<ProviderCatalogView>, String> {
        self.request(ActorCommand::ReloadCatalog)
    }

    pub(crate) fn leave_plan_mode(&self) -> Result<PermissionMode, String> {
        self.request(ActorCommand::LeavePlanMode)
    }

    pub(crate) fn jobs(&self) -> Result<Vec<aox_api::JobView>, String> {
        self.request(ActorCommand::JobsList)
    }

    pub(crate) fn kill_job(&self, id: aox_api::JobId) -> Result<(), String> {
        self.request(|reply| ActorCommand::JobKill { id, reply })
    }

    pub(crate) fn schedules(&self) -> Result<Vec<aox_api::ScheduleView>, String> {
        self.request(ActorCommand::SchedulesList)
    }

    pub(crate) fn set_schedule_active(
        &self,
        id: aox_api::ScheduleId,
        active: bool,
    ) -> Result<aox_api::ScheduleView, String> {
        self.request(|reply| ActorCommand::ScheduleSetActive { id, active, reply })
    }

    pub(crate) fn run_schedule(
        &self,
        id: aox_api::ScheduleId,
    ) -> Result<aox_api::ScheduleView, String> {
        self.request(|reply| ActorCommand::ScheduleRunNow { id, reply })
    }

    pub(crate) fn delete_schedule(&self, id: aox_api::ScheduleId) -> Result<(), String> {
        self.request(|reply| ActorCommand::ScheduleDelete { id, reply })
    }

    pub(crate) fn create_schedule(
        &self,
        title: String,
        prompt: String,
        after_seconds: Option<u64>,
        every_seconds: Option<u64>,
    ) -> Result<aox_api::ScheduleView, String> {
        self.request(|reply| ActorCommand::ScheduleCreate {
            title,
            prompt,
            after_seconds,
            every_seconds,
            reply,
        })
    }

    pub(crate) fn mcp_servers(&self) -> Result<Vec<aox_api::McpServerView>, String> {
        self.request(ActorCommand::McpList)
    }

    pub(crate) fn mcp_set_enabled(&self, name: String, enabled: bool) -> Result<(), String> {
        self.request(|reply| ActorCommand::McpSetEnabled {
            name,
            enabled,
            reply,
        })
    }

    pub(crate) fn mcp_restart(&self, name: String) -> Result<(), String> {
        self.request(|reply| ActorCommand::McpRestart { name, reply })
    }

    pub(crate) fn mcp_begin_oauth(
        &self,
        name: String,
    ) -> Result<crate::events::McpOAuthView, String> {
        self.request(|reply| ActorCommand::McpBeginOAuth { name, reply })
    }

    pub(crate) fn mcp_cancel_oauth(&self, name: String) -> Result<(), String> {
        self.request(|reply| ActorCommand::McpCancelOAuth { name, reply })
    }

    pub(crate) fn goal_command(
        &self,
        command: aox_api::GoalCommand,
    ) -> Result<Option<aox_api::GoalView>, String> {
        self.request(|reply| ActorCommand::GoalCommand { command, reply })
    }

    pub(crate) fn set_goal_round_driver(&self, enabled: bool) -> Result<(), String> {
        self.request(|reply| ActorCommand::SetGoalRoundDriver { enabled, reply })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_provider(
        &self,
        id: String,
        kind: String,
        display_name: Option<String>,
        base_url: Option<String>,
        credential: Option<String>,
        model_key: String,
        model: String,
        make_default: bool,
    ) -> Result<(), String> {
        self.request(|reply| ActorCommand::ProviderAdd {
            id,
            kind,
            display_name,
            base_url,
            credential,
            model_key,
            model,
            make_default,
            reply,
        })
    }

    pub(crate) fn remove_provider(&self, id: String) -> Result<(), String> {
        self.request(|reply| ActorCommand::ProviderRemove { id, reply })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_model(
        &self,
        provider: String,
        key: String,
        model: String,
        display_name: Option<String>,
        context_window: Option<u64>,
        max_output_tokens: Option<u32>,
    ) -> Result<(), String> {
        self.request(|reply| ActorCommand::ModelUpdate {
            provider,
            key,
            model,
            display_name,
            context_window,
            max_output_tokens,
            reply,
        })
    }

    pub(crate) fn configure_plugin(
        &self,
        id: String,
        values: std::collections::BTreeMap<String, String>,
    ) -> Result<(), String> {
        self.request(|reply| ActorCommand::PluginConfigure { id, values, reply })
    }

    pub(crate) fn market_search(
        &self,
        query: String,
    ) -> Result<Vec<aox_api::MarketPluginView>, String> {
        self.request(|reply| ActorCommand::PluginMarketSearch { query, reply })
    }

    pub(crate) fn market_install(
        &self,
        id: String,
        version: String,
    ) -> Result<Vec<aox_api::PluginView>, String> {
        self.request(|reply| ActorCommand::PluginMarketInstall { id, version, reply })
    }

    pub(crate) fn market_rollback(&self, id: String) -> Result<aox_api::PluginView, String> {
        self.request(|reply| ActorCommand::PluginMarketRollback { id, reply })
    }

    pub(crate) fn permission_rules(&self) -> Result<Vec<aox_api::PermissionRuleView>, String> {
        self.request(ActorCommand::PermissionRules)
    }

    pub(crate) fn add_permission_rule(
        &self,
        behavior: aox_types::PermissionBehavior,
        text: String,
    ) -> Result<(), String> {
        self.request(|reply| ActorCommand::AddPermissionRule {
            behavior,
            text,
            reply,
        })
    }

    pub(crate) fn remove_permission_rule(&self, text: String) -> Result<bool, String> {
        self.request(|reply| ActorCommand::RemovePermissionRule { text, reply })
    }

    pub(crate) fn shutdown(mut self) {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = self.tx.send(ActorCommand::Shutdown(tx));
        let _ = rx.recv_timeout(Duration::from_secs(10));
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn subagent_views(ui: &UiController) -> Vec<SubagentView> {
    ui.core()
        .map(|core| core.tasks().iter().map(SubagentView::from_task).collect())
        .unwrap_or_default()
}

fn current_snapshot(ui: &UiController) -> Option<GuiSnapshot> {
    let mut snapshot = GuiSnapshot::from_ui(&ui.snapshot(), subagent_views(ui))?;
    if let Some(core) = ui.core() {
        snapshot.working_directory = core.working_directory();
        snapshot.additional_directories = core.additional_directories();
        snapshot.resume_state = match core.resume_state() {
            aox_session::ResumeState::Balanced => "balanced".to_string(),
            aox_session::ResumeState::InterruptedTurn => "interrupted_turn".to_string(),
        };
    }
    Some(snapshot)
}

/// Opens the core and returns once the initial snapshot has been captured.
pub(crate) fn open(
    project: PathBuf,
    session: Option<SessionId>,
    session_root: PathBuf,
    settings: CoreSettings,
    sink: Arc<EventSink>,
    read_only: bool,
) -> Result<(SessionHandle, GuiSnapshot), String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (tx, rx) = mpsc::channel();
    let thread_project = project.clone();
    let join = std::thread::Builder::new()
        .name("aox-gui-session".to_string())
        .spawn(move || {
            run_actor(
                thread_project,
                session,
                session_root,
                settings,
                sink,
                read_only,
                ready_tx,
                rx,
            )
        })
        .map_err(|error| format!("failed to start the session thread: {error}"))?;

    let opened = ready_rx
        .recv_timeout(Duration::from_secs(120))
        .map_err(|_| "timed out opening the session".to_string())?;
    match opened {
        Ok(snapshot) => Ok((
            SessionHandle {
                tx,
                join: Some(join),
                project,
            },
            snapshot,
        )),
        Err(error) => {
            let (dead_tx, _) = mpsc::sync_channel(1);
            let _ = tx.send(ActorCommand::Shutdown(dead_tx));
            Err(error)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_actor(
    project: PathBuf,
    session: Option<SessionId>,
    session_root: PathBuf,
    settings: CoreSettings,
    sink: Arc<EventSink>,
    read_only: bool,
    ready: SyncSender<Result<GuiSnapshot, String>>,
    commands: Receiver<ActorCommand>,
) {
    let cwd = project.to_string_lossy().to_string();
    let opened = if read_only {
        match session {
            Some(id) => CoreHandle::open_local_read_only(&session_root, id, cwd, &settings),
            None => Err(aox_api::CoreError::InvalidInput(
                "a read-only session must already exist".to_string(),
            )),
        }
    } else {
        CoreHandle::open_local(&session_root, session, cwd, &settings)
    };
    let core = match opened {
        Ok(core) => core,
        Err(error) => {
            let _ = ready.send(Err(error.notice().text()));
            return;
        }
    };

    let startup_notices = core.startup_notices().to_vec();
    let (mut ui, initial) = UiController::attach(core, aox_api::SelectionSource::Gui);
    let Some(mut first) = GuiSnapshot::from_ui(&initial, subagent_views(&ui)) else {
        let _ = ready.send(Err("the session snapshot is unavailable".to_string()));
        ui.shutdown();
        return;
    };
    if let Some(core) = ui.core() {
        first.working_directory = core.working_directory();
        first.additional_directories = core.additional_directories();
    }
    first.notices.extend(startup_notices);
    let session_id = first.session_id.clone();
    if ready.send(Ok(first.clone())).is_err() {
        ui.shutdown();
        return;
    }
    sink.emit(GuiEvent::Snapshot {
        session_id: session_id.clone(),
        snapshot: Box::new(first),
    });

    let mut dirty = false;
    let mut last_emit = Instant::now();
    let mut pending_text = String::new();
    let mut pending_reasoning = String::new();
    let mut pending_tool: Option<String> = None;

    loop {
        let poll = ui.poll_events();
        if let Some(dropped) = poll.lagged {
            sink.emit(GuiEvent::Notice {
                level: "warning".to_string(),
                text: format!("{dropped} session events were dropped; the view was refreshed."),
            });
            dirty = true;
        }
        for event in poll.events {
            ui.observe(&event);
            match event {
                CoreEvent::Stream(StreamDelta::Text(text)) => pending_text.push_str(&text),
                CoreEvent::Stream(StreamDelta::Reasoning(text)) => {
                    pending_reasoning.push_str(&text)
                }
                CoreEvent::Stream(StreamDelta::ToolCall(name)) => pending_tool = Some(name),
                CoreEvent::Stream(StreamDelta::ToolProgress { tool, message, .. }) => {
                    pending_tool = Some(format!("{tool}: {message}"));
                }
                _ => dirty = true,
            }
        }

        if !pending_text.is_empty() || !pending_reasoning.is_empty() || pending_tool.is_some() {
            sink.emit(GuiEvent::Stream {
                session_id: session_id.clone(),
                text: std::mem::take(&mut pending_text),
                reasoning: std::mem::take(&mut pending_reasoning),
                tool: pending_tool.take(),
            });
        }

        if dirty && last_emit.elapsed() >= Duration::from_millis(40) {
            if let Some(snapshot) = current_snapshot(&ui) {
                sink.emit(GuiEvent::Snapshot {
                    session_id: session_id.clone(),
                    snapshot: Box::new(snapshot),
                });
            }
            dirty = false;
            last_emit = Instant::now();
        }

        let command = match commands.recv_timeout(Duration::from_millis(20)) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        let mut exit = false;
        match command {
            ActorCommand::Snapshot(reply) => {
                let _ = reply.send(
                    current_snapshot(&ui)
                        .ok_or_else(|| "the session snapshot is unavailable".to_string()),
                );
            }
            ActorCommand::Submit {
                message,
                priority,
                reply,
            } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::Submit { message, priority })
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::Cancel(reply) => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::CancelTurn)
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::Approve { id, outcome, reply } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::Approve { id, outcome })
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::Answer {
                call,
                outcome,
                reply,
            } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::AnswerQuestion { call, outcome })
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::SelectModel {
                selection,
                scope,
                reply,
            } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::SelectModel { selection, scope })
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::Rewind(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| core.rewind_last_turn().map_err(|error| error.to_string()));
                let _ = reply.send(result);
            }
            ActorCommand::Compact(reply) => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::Compact)
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::EditQueued { id, text, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.edit_queued(id, text)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::RemoveQueued { id, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| core.remove_queued(id).map_err(|error| error.to_string()));
                let _ = reply.send(result);
            }
            ActorCommand::StopTask { id, reply } => {
                let _ = reply.send(Ok(ui.core().is_some_and(|core| core.stop_task(id))));
            }
            ActorCommand::ContinueInterrupted(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.continue_interrupted()
                            .map(|id| id.map(|id| id.to_string()))
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::Diagnostics(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .map(|core| core.export_diagnostics());
                let _ = reply.send(result);
            }
            ActorCommand::SetWorkingDirectory { path, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.set_working_directory(path.as_str())
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::SetAdditionalDirectories { roots, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        let paths: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
                        core.set_additional_directories(&paths)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::SetCredential {
                provider,
                secret,
                reply,
            } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::SetCredential {
                        provider,
                        secret: SecretString::new(secret),
                    })
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::ClearCredential { provider, reply } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::ClearCredential { provider })
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::TestProvider { provider, reply } => {
                let result = ui
                    .dispatch(UiIntent::TestProvider { provider })
                    .map_err(|error| error.to_string())
                    .and_then(|outcome| {
                        outcome
                            .provider_test
                            .ok_or_else(|| "provider test returned no result".to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::ReloadCatalog(reply) => {
                let result = ui
                    .dispatch(UiIntent::ReloadCatalog)
                    .map(|_| ui.catalog())
                    .map_err(|error| error.to_string());
                let _ = reply.send(result);
            }
            ActorCommand::LeavePlanMode(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .map(CoreHandle::leave_plan_mode);
                let _ = reply.send(result);
            }
            ActorCommand::JobsList(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .map(|core| core.jobs().list());
                let _ = reply.send(result);
            }
            ActorCommand::JobKill { id, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.jobs()
                            .kill(id, None)
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::SchedulesList(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| core.schedule().list_result().map_err(|error| error.message));
                let _ = reply.send(result);
            }
            ActorCommand::ScheduleSetActive { id, active, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.schedule()
                            .set_active(id, active, None)
                            .map_err(|error| error.message)
                    });
                let _ = reply.send(result);
            }
            ActorCommand::ScheduleRunNow { id, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| core.schedule().run_now(id).map_err(|error| error.message));
                let _ = reply.send(result);
            }
            ActorCommand::ScheduleDelete { id, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.schedule()
                            .delete(id, None)
                            .map_err(|error| error.message)
                    });
                let _ = reply.send(result);
            }
            ActorCommand::ScheduleCreate {
                title,
                prompt,
                after_seconds,
                every_seconds,
                reply,
            } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        let timing = if let Some(seconds) = after_seconds {
                            aox_api::ScheduleTiming::After {
                                after_seconds: seconds,
                            }
                        } else if let Some(seconds) = every_seconds {
                            aox_api::ScheduleTiming::Every {
                                every_seconds: seconds,
                            }
                        } else {
                            return Err("a schedule needs a delay or interval".to_string());
                        };
                        let request = aox_api::ScheduleCreateRequest {
                            title,
                            prompt,
                            timing,
                            target: Some(aox_api::ScheduleTargetRequest::NewOnce {
                                cwd: Some(core.working_directory()),
                            }),
                        };
                        core.schedule()
                            .create(request, None)
                            .map_err(|error| error.message)
                    });
                let _ = reply.send(result);
            }
            ActorCommand::McpList(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .map(|core| core.mcp_servers());
                let _ = reply.send(result);
            }
            ActorCommand::McpSetEnabled {
                name,
                enabled,
                reply,
            } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.mcp_set_enabled(&name, enabled)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::McpRestart { name, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| core.mcp_restart(&name).map_err(|error| error.to_string()));
                let _ = reply.send(result);
            }
            ActorCommand::McpBeginOAuth { name, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.mcp_begin_oauth(&name)
                            .map(|attempt| crate::events::McpOAuthView {
                                id: attempt.id,
                                phase: attempt.phase.as_str().to_string(),
                                authorization_url: attempt.authorization_url,
                                last_error: attempt.last_error,
                            })
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::McpCancelOAuth { name, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.mcp_cancel_oauth(&name)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::GoalCommand { command, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.goal_command(command)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::SetGoalRoundDriver { enabled, reply } => {
                if let Some(core) = ui.core() {
                    core.set_goal_round_driver(enabled);
                    let _ = reply.send(Ok(()));
                } else {
                    let _ = reply.send(Err("no core is attached".to_string()));
                }
            }
            ActorCommand::ProviderAdd {
                id,
                kind,
                display_name,
                base_url,
                credential,
                model_key,
                model,
                make_default,
                reply,
            } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        let auth = if credential.is_some() {
                            aox_api::ProviderAuth::Credential
                        } else {
                            aox_api::ProviderAuth::None
                        };
                        let provider = aox_config::ProviderConfigPatch {
                            id: id.clone(),
                            kind,
                            display_name,
                            auth,
                            credential,
                            base_url,
                        };
                        let model_patch = aox_config::ModelConfigPatch {
                            provider: id,
                            key: model_key,
                            model,
                            display_name: None,
                            context_window: None,
                            max_output_tokens: None,
                            ..Default::default()
                        };
                        core.add_provider(provider, model_patch, make_default)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::ProviderRemove { id, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.remove_provider_config(&id)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::ModelUpdate {
                provider,
                key,
                model,
                display_name,
                context_window,
                max_output_tokens,
                reply,
            } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.update_model_config(&aox_config::ModelConfigPatch {
                            provider,
                            key,
                            model,
                            display_name,
                            context_window,
                            max_output_tokens,
                            ..Default::default()
                        })
                        .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::PluginConfigure { id, values, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.plugin_configure(&id, values)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::PluginMarketSearch { query, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.plugin_market_search(&query)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::PluginMarketInstall { id, version, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.plugin_market_install(&id, &version)
                            .map_err(|error| error.to_string())
                    })
                    .and_then(|_| aox_api::plugin_views().map_err(|error| error.to_string()));
                let _ = reply.send(result);
            }
            ActorCommand::PluginMarketRollback { id, reply } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.plugin_market_rollback(&id)
                            .map_err(|error| error.to_string())
                    })
                    .and_then(|_| {
                        let views = aox_api::plugin_views().map_err(|error| error.to_string())?;
                        views
                            .into_iter()
                            .find(|view| view.id == id)
                            .ok_or_else(|| "rolled back plugin is not indexed".to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::PermissionRules(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .map(|core| core.permission_rules());
                let _ = reply.send(result);
            }
            ActorCommand::AddPermissionRule {
                behavior,
                text,
                reply,
            } => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| {
                        core.add_permission_rule(behavior, &text)
                            .map_err(|error| error.to_string())
                    });
                let _ = reply.send(result);
            }
            ActorCommand::RemovePermissionRule { text, reply } => {
                let removed = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .map(|core| core.remove_permission_rule(&text));
                let _ = reply.send(removed);
            }
            ActorCommand::SetPermission {
                mode,
                acknowledged,
                reply,
            } => {
                let result = ui
                    .dispatch(UiIntent::SetPermissionMode { mode, acknowledged })
                    .and_then(|_| {
                        ui.settings_view().ok_or_else(|| {
                            aox_ui::UiError::Invalid(
                                "the runtime option registry is unavailable".to_string(),
                            )
                        })
                    })
                    .map_err(|error| error.to_string());
                let _ = reply.send(result);
            }
            ActorCommand::UpdateSetting { key, value, reply } => {
                let _ = reply.send(
                    ui.update_setting(&key, value)
                        .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::Settings(reply) => {
                let _ = reply.send(
                    ui.settings_view()
                        .ok_or_else(|| "the runtime option registry is unavailable".to_string()),
                );
            }
            ActorCommand::SaveAgentDefaults(reply) => {
                let result = ui
                    .core()
                    .ok_or_else(|| "no core is attached".to_string())
                    .and_then(|core| core.save_agent_defaults().map(|_| ()));
                let _ = reply.send(result);
            }
            ActorCommand::Shutdown(reply) => {
                let _ = reply.send(());
                exit = true;
            }
        }

        if exit {
            break;
        }
        if let Some(snapshot) = current_snapshot(&ui) {
            sink.emit(GuiEvent::Snapshot {
                session_id: session_id.clone(),
                snapshot: Box::new(snapshot),
            });
        }
        dirty = false;
        last_emit = Instant::now();
    }

    ui.shutdown();
}
