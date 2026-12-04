use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use aox_api::{
    ApprovalId, ApprovalOutcome, CoreEvent, CoreHandle, CoreSettings, Message, ModelSelection,
    PermissionMode, QuestionOutcome, SelectionScope, SessionId, SettingValue, SettingsView,
    StreamDelta, ToolCallId,
};
use aox_ui::{SubmitPriority, UiController, UiIntent};

use crate::events::{EventSink, GuiEvent, GuiSnapshot};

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
        reply: SyncSender<Result<(), String>>,
    },
    SetPermission {
        mode: PermissionMode,
        reply: SyncSender<Result<(), String>>,
    },
    UpdateSetting {
        key: String,
        value: SettingValue,
        reply: SyncSender<Result<SettingsView, String>>,
    },
    Settings(SyncSender<Result<SettingsView, String>>),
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

    pub(crate) fn select_model(&self, selection: ModelSelection) -> Result<(), String> {
        self.request(|reply| ActorCommand::SelectModel { selection, reply })
    }

    pub(crate) fn set_permission(&self, mode: PermissionMode) -> Result<(), String> {
        self.request(|reply| ActorCommand::SetPermission { mode, reply })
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

    pub(crate) fn shutdown(mut self) {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = self.tx.send(ActorCommand::Shutdown(tx));
        let _ = rx.recv_timeout(Duration::from_secs(10));
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Opens the core and returns once the initial snapshot has been captured.
pub(crate) fn open(
    project: PathBuf,
    session: Option<SessionId>,
    session_root: PathBuf,
    settings: CoreSettings,
    sink: Arc<EventSink>,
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
    ready: SyncSender<Result<GuiSnapshot, String>>,
    commands: Receiver<ActorCommand>,
) {
    let core = match CoreHandle::open_local(
        &session_root,
        session,
        project.to_string_lossy().to_string(),
        &settings,
    ) {
        Ok(core) => core,
        Err(error) => {
            let _ = ready.send(Err(error.notice().text()));
            return;
        }
    };

    let (mut ui, initial) = UiController::attach(core, aox_api::SelectionSource::Gui);
    let Some(first) = GuiSnapshot::from_ui(&initial) else {
        let _ = ready.send(Err("the session snapshot is unavailable".to_string()));
        ui.shutdown();
        return;
    };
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
            if let Some(snapshot) = GuiSnapshot::from_ui(&ui.snapshot()) {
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
                    GuiSnapshot::from_ui(&ui.snapshot())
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
            ActorCommand::SelectModel { selection, reply } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::SelectModel {
                        selection,
                        scope: SelectionScope::Session,
                    })
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
                );
            }
            ActorCommand::SetPermission { mode, reply } => {
                let _ = reply.send(
                    ui.dispatch(UiIntent::SetPermissionMode(mode))
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                );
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
            ActorCommand::Shutdown(reply) => {
                let _ = reply.send(());
                exit = true;
            }
        }

        if exit {
            break;
        }
        if let Some(snapshot) = GuiSnapshot::from_ui(&ui.snapshot()) {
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
