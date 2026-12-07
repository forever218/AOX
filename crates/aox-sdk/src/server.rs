use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aox_adapter::{
    notification, parse_line, read_limited, request, resolve_workspace_path, result, Incoming,
    Loader, RpcError, MAX_LINE_BYTES, METHOD_NOT_FOUND,
};
use aox_api::{
    provider_adapter, AbortReason, AgentStatus, ApprovalId, ApprovalOutcome, CoreError, CoreEvent,
    CoreHandle, CoreSettings, ErrorCode, Message, MessageId, MessageRole, MessageSource,
    ModelSelection, Notice, PermissionMode, SelectionSource, SessionEventData, SessionId,
    SubagentLifecycleEvent, SubagentTaskStatus,
};
use aox_commands::{Builtin, CommandRegistry, ParsedCommand};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::{
    supported_image_mime, ContentBlock, MAX_IMAGE_BASE64_BYTES, MAX_MEDIA_PER_REQUEST,
};
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

const MAX_REQUESTED_APPROVALS: usize = 256;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const QUIET_CHECK: Duration = Duration::from_millis(25);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

type HostPending = Arc<Mutex<HashMap<u64, std::sync::mpsc::SyncSender<Result<Value, RpcError>>>>>;

pub struct Options {
    pub config: Option<PathBuf>,
    pub trust_project: bool,
}

pub async fn run(options: Options) -> anyhow::Result<()> {
    let process_cwd = std::env::current_dir()?;
    let loader = Arc::new(Loader {
        config_path: options.config,
        trust_store: aox_api::default_trust_store(),
        process_cwd,
        trust_project: options.trust_project,
    });
    let (writer, receiver) = mpsc::channel(1_024);
    let mut writer_task = tokio::spawn(writer_loop(receiver));
    let shared = Arc::new(Shared {
        writer,
        loader,
        factory: Mutex::new(None),
        initializing: tokio::sync::Mutex::new(()),
        creating: tokio::sync::Mutex::new(()),
        sessions: Mutex::new(HashMap::new()),
        pending: Mutex::new(HashMap::new()),
        next_request: Arc::new(AtomicU64::new(1)),
        host_pending: Arc::new(Mutex::new(HashMap::new())),
        shutting_down: AtomicBool::new(false),
        closed: CancellationToken::new(),
    });
    let mut requests = JoinSet::new();

    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let read = tokio::select! {
            _ = shared.closed.cancelled() => break,
            read = read_limited(&mut reader, &mut buffer, MAX_LINE_BYTES) => match read {
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                    eprintln!("aox-sdk: inbound frame exceeds the size limit");
                    break;
                }
                Err(error) => return Err(error.into()),
            },
        };
        if read == 0 {
            break;
        }
        if buffer.last() == Some(&b'\n') {
            buffer.pop();
        }
        if buffer.last() == Some(&b'\r') {
            buffer.pop();
        }
        if buffer.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(&buffer);
        let incoming = match parse_line(&line) {
            Ok(incoming) => incoming,
            Err(parse_error) => {
                eprintln!("aox-sdk: invalid JSON-RPC message: {parse_error:?}");
                continue;
            }
        };
        match incoming {
            Incoming::Request { id, method, params } => {
                let shared = shared.clone();
                requests.spawn(async move {
                    let response = handle_request(&shared, &method, params).await;
                    let value = match response {
                        Ok(value) => result(&id, value),
                        Err(rpc_error) => aox_adapter::error(&id, &rpc_error),
                    };
                    let _ = shared.send(value).await;
                    if method == "shutdown" {
                        shared.closed.cancel();
                    }
                });
            }
            Incoming::Notification { method, params } => {
                if method == "session/cancel" {
                    let shared = shared.clone();
                    requests.spawn(async move {
                        let _ = session_cancel(&shared, params).await;
                    });
                }
            }
            Incoming::Response { id, result } => {
                let Some(id) = id.as_u64() else {
                    continue;
                };
                let sender = shared
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
                if let Some(sender) = sender {
                    let _ = sender.send(result);
                    continue;
                }
                let host = shared
                    .host_pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
                if let Some(sender) = host {
                    let _ = sender.send(result);
                }
            }
        }
    }

    shared.closed.cancel();
    shared.fail_pending();
    requests.shutdown().await;
    close_all(&shared).await;
    drop(shared);
    if tokio::time::timeout(Duration::from_secs(5), &mut writer_task)
        .await
        .is_err()
    {
        writer_task.abort();
    }
    Ok(())
}

async fn writer_loop(mut receiver: mpsc::Receiver<Value>) {
    let mut stdout = tokio::io::BufWriter::new(tokio::io::stdout());
    while let Some(value) = receiver.recv().await {
        let Ok(mut bytes) = serde_json::to_vec(&value) else {
            continue;
        };
        bytes.push(b'\n');
        if stdout.write_all(&bytes).await.is_err() {
            break;
        }
        if stdout.flush().await.is_err() {
            break;
        }
    }
    let _ = stdout.flush().await;
}

#[derive(Clone)]
struct Factory {
    cwd: PathBuf,
    session_root: PathBuf,
    settings: CoreSettings,
    approval_requests: bool,
    user_questions: bool,
}

impl Factory {
    fn settings(&self, mode: Option<PermissionMode>, bypass_acknowledged: bool) -> CoreSettings {
        let mut settings = self.settings.clone();
        settings.bypass_acknowledged |= bypass_acknowledged;
        if let Some(mode) = mode {
            settings.permission_mode = mode;
        }
        settings
    }
}

struct Shared {
    writer: mpsc::Sender<Value>,
    loader: Arc<Loader>,
    factory: Mutex<Option<Factory>>,
    initializing: tokio::sync::Mutex<()>,
    creating: tokio::sync::Mutex<()>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>,
    /// Responses to synchronous host hook requests from a blocking task.
    host_pending: HostPending,
    next_request: Arc<AtomicU64>,
    shutting_down: AtomicBool,
    closed: CancellationToken,
}

impl Shared {
    async fn send(&self, value: Value) -> Result<(), RpcError> {
        self.writer
            .send(value)
            .await
            .map_err(|_| RpcError::internal_error("SDK output is closed"))
    }

    async fn notify(&self, method: &str, params: Value) {
        let _ = self.send(notification(method, params)).await;
    }

    async fn request_client(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, sender);
        if self.send(request(id, method, params)).await.is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&id);
            return Err(RpcError::internal_error("SDK output is closed"));
        }
        let result = tokio::select! {
            biased;
            _ = self.closed.cancelled() => Err(RpcError::internal_error("SDK connection is closing")),
            response = receiver => response.unwrap_or_else(|_| Err(RpcError::internal_error("SDK client disconnected"))),
            _ = tokio::time::sleep(timeout) => Err(RpcError::internal_error("SDK client request timed out")),
        };
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
        result
    }

    fn fail_pending(&self) {
        let pending = std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for (_, sender) in pending {
            let _ = sender.send(Err(RpcError::internal_error("SDK connection closed")));
        }
        let host = std::mem::take(
            &mut *self
                .host_pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for (_, sender) in host {
            let _ = sender.send(Err(RpcError::internal_error("SDK connection closed")));
        }
    }

    fn factory(&self) -> Result<Factory, RpcError> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(RpcError::internal_error("SDK server is shutting down"));
        }
        self.factory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or_else(|| RpcError::invalid_input("SDK server is not initialized"))
    }

    fn session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
            .cloned()
    }
}

struct Session {
    id: String,
    core: CoreHandle,
    commands: Mutex<CommandRegistry>,
    state: Arc<Mutex<SessionState>>,
    notify: Arc<Notify>,
    pump: Mutex<Option<tokio::task::JoinHandle<()>>>,
    closed: CancellationToken,
}

struct SessionState {
    status: AgentStatus,
    queued: usize,
    seq: u64,
    pending_messages: HashSet<MessageId>,
    limit_notice: Option<Notice>,
    closed: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            status: AgentStatus::Idle,
            queued: 0,
            seq: 0,
            pending_messages: HashSet::new(),
            limit_notice: None,
            closed: false,
        }
    }
}

impl Session {
    fn start(
        shared: Arc<Shared>,
        core: CoreHandle,
        id: String,
        approval_requests: bool,
        user_questions: bool,
    ) -> Arc<Self> {
        let state = Arc::new(Mutex::new(SessionState {
            status: core.status(),
            // A recovered next-turn entry may be claimed as soon as the pump
            // subscribes; seed the count so `session/wait` does not return early.
            // Only next-turn entries open a turn; a lone steer must not block
            // `session/wait`.
            queued: core.queue().map_or(0, |queue| queue.next_turn.len()),
            ..SessionState::default()
        }));
        let notify = Arc::new(Notify::new());
        let closed = CancellationToken::new();
        let include_project = shared
            .factory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(|factory| factory.settings.trust_project);
        let assembly = core.assembly();
        let commands = CommandRegistry::discover_with_contributions(
            Path::new(&core.working_directory()),
            include_project,
            &assembly.command_files,
            &assembly.skill_roots,
        );
        let session = Arc::new(Self {
            id: id.clone(),
            core: core.clone(),
            commands: Mutex::new(commands),
            state: state.clone(),
            notify: notify.clone(),
            pump: Mutex::new(None),
            closed: closed.clone(),
        });
        let events = core.subscribe();
        let pump = tokio::spawn(pump_events(
            shared,
            core,
            id,
            approval_requests,
            user_questions,
            events,
            state,
            notify,
            closed,
        ));
        *session
            .pump
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(pump);
        session
    }

    async fn prompt(&self, message: Message) -> Result<MessageId, RpcError> {
        let id = message.id;
        // The lock spans admission so close() cannot interleave with it and
        // leave a durable prompt behind a session the caller was told closed.
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.closed {
            return Err(RpcError::notice_internal(&Notice::plain(
                ErrorCode::SessionClosed,
            )));
        }
        state.pending_messages.insert(id);
        state.limit_notice = None;
        if let Err(error) = self.core.submit_message(message) {
            state.pending_messages.remove(&id);
            return Err(RpcError::notice_internal(&error.notice()));
        }
        Ok(id)
    }

    async fn wait(&self) -> Result<(), RpcError> {
        loop {
            let notified = self.notify.notified();
            if let Err(error) = self.core.when_idle().await {
                return Err(RpcError::notice_internal(&error.notice()));
            }
            let (queued, pending, seq, limit) = {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.closed {
                    return Err(RpcError::notice_internal(&Notice::plain(
                        ErrorCode::SessionClosed,
                    )));
                }
                (
                    state.queued,
                    state.pending_messages.is_empty(),
                    state.seq,
                    state.limit_notice.clone(),
                )
            };
            if self.core.turn_limited() {
                let error = limit.unwrap_or_else(|| Notice::plain(ErrorCode::TurnLimit));
                return Err(RpcError::notice_internal(&error));
            }
            // The core owns status and queue length; the pump's copies can be
            // stale after a lagged event stream.
            let status = self.core.status();
            let queued = self
                .core
                .queue()
                .map_or(queued, |queue| queue.next_turn.len());
            if !pending && status == AgentStatus::Idle && queued == 0 {
                // The receipt's UserMessage event can be evicted on a lagged
                // stream; an idle core with an empty queue already admitted it.
                self.state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .pending_messages
                    .clear();
                continue;
            }
            let running = self
                .core
                .tasks()
                .iter()
                .any(|task| task.status == SubagentTaskStatus::Running);
            if status == AgentStatus::Idle && queued == 0 && pending && !running {
                tokio::time::sleep(QUIET_CHECK).await;
                let stable = {
                    let state = self
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    !state.closed
                        && state.pending_messages.is_empty()
                        && state.seq == seq
                        && self.core.status() == AgentStatus::Idle
                        && self
                            .core
                            .queue()
                            .is_ok_and(|queue| queue.next_turn.is_empty())
                        && !self
                            .core
                            .tasks()
                            .iter()
                            .any(|task| task.status == SubagentTaskStatus::Running)
                };
                if stable {
                    return Ok(());
                }
                continue;
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
    }

    async fn cancel(&self, keep_inbox: bool) -> Result<(), RpcError> {
        self.core
            .cancel(AbortReason::UserCancel, keep_inbox)
            .map_err(|error| RpcError::core_failure(&error))?;
        if !keep_inbox {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.pending_messages.clear();
            state.queued = 0;
        }
        self.notify.notify_waiters();
        Ok(())
    }

    fn cwd(&self) -> String {
        self.core.working_directory()
    }

    async fn close(&self) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.closed = true;
            state.pending_messages.clear();
        }
        self.closed.cancel();
        self.notify.notify_waiters();
        let pump = self
            .pump
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(pump) = pump {
            pump.abort();
        }
        let core = self.core.clone();
        let join = tokio::task::spawn_blocking(move || core.shutdown());
        if tokio::time::timeout(SHUTDOWN_TIMEOUT, join).await.is_err() {
            eprintln!("aox-sdk: core shutdown timed out");
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn pump_events(
    shared: Arc<Shared>,
    core: CoreHandle,
    id: String,
    approval_requests: bool,
    user_questions: bool,
    mut events: broadcast::Receiver<CoreEvent>,
    state: Arc<Mutex<SessionState>>,
    notify: Arc<Notify>,
    closed: CancellationToken,
) {
    let mut requested: HashSet<ApprovalId> = HashSet::new();
    let mut requested_question: Option<aox_api::ToolCallId> = None;
    loop {
        let event = tokio::select! {
            _ = closed.cancelled() => break,
            event = events.recv() => event,
        };
        match event {
            Ok(CoreEvent::Session(event)) => {
                let seq = event.seq.get();
                let user_message = match &event.data {
                    SessionEventData::UserMessage { message } => Some(message.id),
                    _ => None,
                };
                shared
                    .notify("session.event", json!({"sessionId": id, "event": event}))
                    .await;
                if matches!(&event.data, SessionEventData::ModelSelectionChanged { .. }) {
                    let view = core.selection_view();
                    shared
                        .notify(
                            "session/model/changed",
                            json!({
                                "sessionId": id,
                                "selection": view.selected,
                                "lastUsed": view.last_used,
                                "pending": view.pending
                            }),
                        )
                        .await;
                }
                let turn_ended = matches!(&event.data, SessionEventData::TurnEnd { .. });
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.seq = seq;
                if let Some(message_id) = user_message {
                    state.pending_messages.remove(&message_id);
                }
                drop(state);
                if turn_ended {
                    requested.clear();
                }
            }
            Ok(CoreEvent::Conversation(view)) => {
                let queued = core
                    .queue()
                    .map_or(view.queued_inputs, |queue| queue.next_turn.len());
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.status = view.status;
                state.queued = queued;
                drop(state);
                if let Some(approval) = &view.pending_approval {
                    requested.retain(|existing| *existing == approval.id);
                    if requested.len() >= MAX_REQUESTED_APPROVALS {
                        requested.clear();
                    }
                    if requested.insert(approval.id) {
                        if approval_requests {
                            tokio::spawn(request_approval(
                                shared.clone(),
                                core.clone(),
                                id.clone(),
                                approval.clone(),
                            ));
                        } else {
                            let _ = core.respond_permission(approval.id, ApprovalOutcome::Rejected);
                        }
                    }
                } else {
                    requested.clear();
                }
                let pending_question = view
                    .pending_question
                    .as_ref()
                    .map(|question| question.call_id.clone());
                if pending_question != requested_question {
                    requested_question = pending_question;
                    if let Some(question) = &view.pending_question {
                        if user_questions {
                            tokio::spawn(request_user_questions(
                                shared.clone(),
                                core.clone(),
                                id.clone(),
                                question.clone(),
                            ));
                        } else {
                            let _ = core.respond_question(
                                question.call_id.clone(),
                                aox_api::QuestionOutcome::Unavailable,
                            );
                        }
                    }
                }
            }
            Ok(CoreEvent::Question(question)) => {
                let pending_question = question.as_ref().map(|question| question.call_id.clone());
                if pending_question != requested_question {
                    requested_question = pending_question;
                    if let Some(question) = question {
                        if user_questions {
                            tokio::spawn(request_user_questions(
                                shared.clone(),
                                core.clone(),
                                id.clone(),
                                question,
                            ));
                        } else {
                            let _ = core.respond_question(
                                question.call_id,
                                aox_api::QuestionOutcome::Unavailable,
                            );
                        }
                    }
                }
            }
            Ok(CoreEvent::Status(status)) => {
                // Maintenance and Disposed are core-local; the SDK wire keeps
                // the DSH-shaped idle/running pair and emits only transitions.
                let value = match status {
                    AgentStatus::Idle => Some("idle"),
                    AgentStatus::Running => Some("running"),
                    AgentStatus::Maintenance | AgentStatus::Disposed => None,
                };
                let changed = {
                    let mut state = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let changed = state.status != status;
                    state.status = status;
                    if matches!(status, AgentStatus::Idle | AgentStatus::Disposed) {
                        requested.clear();
                    }
                    if status == AgentStatus::Disposed {
                        state.closed = true;
                    }
                    changed
                };
                if changed {
                    if let Some(value) = value {
                        shared
                            .notify("session.status", json!({"sessionId": id, "status": value}))
                            .await;
                    }
                }
                if matches!(status, AgentStatus::Idle | AgentStatus::Disposed) {
                    requested.clear();
                }
                if status == AgentStatus::Disposed {
                    shared
                        .sessions
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&id);
                    notify.notify_waiters();
                    break;
                }
            }
            Ok(CoreEvent::Error(error)) => {
                if error.code() == ErrorCode::TurnLimit {
                    state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .limit_notice = Some(error);
                }
            }
            Ok(CoreEvent::QueueChanged(count)) => {
                let queued = core.queue().map_or(count, |queue| queue.next_turn.len());
                state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .queued = queued;
            }
            Ok(CoreEvent::Stream(delta)) => {
                shared
                    .notify(
                        "session/stream",
                        json!({
                            "sessionId": id,
                            "delta": delta,
                        }),
                    )
                    .await;
            }
            Ok(CoreEvent::Subagent(subagent)) => {
                emit_subagent_event(&shared, &id, &subagent).await;
            }
            Ok(CoreEvent::Projections(_)) => {}
            Err(broadcast::error::RecvError::Closed) => {
                state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .closed = true;
                break;
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                if core.status() == AgentStatus::Disposed {
                    state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .closed = true;
                    shared
                        .sessions
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&id);
                    notify.notify_waiters();
                    break;
                }
                eprintln!("aox-sdk: session event stream lagged ({skipped})");
                let after_seq = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .seq;
                for event in core.events_since(after_seq) {
                    let seq = event.seq.get();
                    let user_message = match &event.data {
                        SessionEventData::UserMessage { message } => Some(message.id),
                        _ => None,
                    };
                    shared
                        .notify("session.event", json!({"sessionId": id, "event": event}))
                        .await;
                    let turn_ended = matches!(&event.data, SessionEventData::TurnEnd { .. });
                    {
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.seq = guard.seq.max(seq);
                        if let Some(message_id) = user_message {
                            guard.pending_messages.remove(&message_id);
                        }
                    }
                    if turn_ended {
                        requested.clear();
                    }
                }
                if let Some(view) = core.conversation_view() {
                    let queued = core
                        .queue()
                        .map_or(view.queued_inputs, |queue| queue.next_turn.len());
                    {
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.status = view.status;
                        guard.queued = queued;
                    }
                    if let Some(approval) = &view.pending_approval {
                        requested.retain(|existing| *existing == approval.id);
                        if requested.insert(approval.id) {
                            if approval_requests {
                                tokio::spawn(request_approval(
                                    shared.clone(),
                                    core.clone(),
                                    id.clone(),
                                    approval.clone(),
                                ));
                            } else {
                                let _ =
                                    core.respond_permission(approval.id, ApprovalOutcome::Rejected);
                            }
                        }
                    } else {
                        requested.clear();
                    }
                    let pending_question = view
                        .pending_question
                        .as_ref()
                        .map(|question| question.call_id.clone());
                    if pending_question != requested_question {
                        requested_question = pending_question;
                        if let Some(question) = &view.pending_question {
                            if user_questions {
                                tokio::spawn(request_user_questions(
                                    shared.clone(),
                                    core.clone(),
                                    id.clone(),
                                    question.clone(),
                                ));
                            } else {
                                let _ = core.respond_question(
                                    question.call_id.clone(),
                                    aox_api::QuestionOutcome::Unavailable,
                                );
                            }
                        }
                    }
                }
                notify.notify_waiters();
            }
        }
        notify.notify_waiters();
    }
    requested.clear();
    notify.notify_waiters();
}

async fn emit_subagent_event(
    shared: &Arc<Shared>,
    session_id: &str,
    subagent: &SubagentLifecycleEvent,
) {
    let duration_ms = u64::try_from(subagent.duration_ms).unwrap_or(u64::MAX);
    match subagent.action.as_str() {
        "started" => {
            shared
                .notify(
                    "subagent.started",
                    json!({
                        "parentSessionId": session_id,
                        "childSessionId": subagent.child_id.to_string(),
                        "name": subagent.name,
                        "status": subagent.status,
                    }),
                )
                .await;
        }
        "progress" => {
            shared
                .notify(
                    "subagent.progress",
                    json!({
                        "parentSessionId": session_id,
                        "childSessionId": subagent.child_id.to_string(),
                        "name": subagent.name,
                        "status": subagent.status,
                        "toolUses": subagent.tool_uses,
                        "durationMs": duration_ms,
                    }),
                )
                .await;
        }
        other => {
            let ok = other == "completed";
            shared
                .notify(
                    "subagent.finished",
                    json!({
                        "provider": "local",
                        "agentId": subagent.child_id.to_string(),
                        "parentSessionId": session_id,
                        "childSessionId": subagent.child_id.to_string(),
                        "name": subagent.name,
                        "status": if ok { "ok" } else { "error" },
                        "stopReason": other,
                        "taskStatus": subagent.status,
                        "toolUses": subagent.tool_uses,
                        "durationMs": duration_ms,
                    }),
                )
                .await;
        }
    }
}

async fn request_user_questions(
    shared: Arc<Shared>,
    core: CoreHandle,
    session_id: String,
    question: aox_api::QuestionView,
) {
    let params = json!({
        "sessionId": session_id,
        "callId": question.call_id.to_string(),
        "intent": question.intent,
        "detail": question.detail,
        "questions": question.questions,
    });
    let outcome = match shared
        .request_client("user-questions/request", params, APPROVAL_TIMEOUT)
        .await
    {
        Ok(value) => question_outcome(&value, &question.questions),
        Err(_) => aox_api::QuestionOutcome::Unavailable,
    };
    let _ = core.respond_question(question.call_id, outcome);
}

fn question_outcome(
    value: &Value,
    questions: &[aox_api::UserQuestion],
) -> aox_api::QuestionOutcome {
    if value.get("cancelled").and_then(Value::as_bool) == Some(true) {
        return aox_api::QuestionOutcome::Cancelled;
    }
    let Some(answers) = value.get("answers") else {
        return aox_api::QuestionOutcome::Unavailable;
    };
    let batch: aox_api::UserAnswerBatch = match serde_json::from_value(json!({"answers": answers}))
    {
        Ok(batch) => batch,
        Err(_) => return aox_api::QuestionOutcome::Unavailable,
    };
    if batch.validate(questions).is_err() {
        return aox_api::QuestionOutcome::Unavailable;
    }
    aox_api::QuestionOutcome::Answered(batch)
}

async fn request_approval(
    shared: Arc<Shared>,
    core: CoreHandle,
    session_id: String,
    approval: aox_api::ApprovalView,
) {
    let mut params = json!({
        "sessionId": session_id,
        "toolName": approval.tool_name,
    });
    if let Some(object) = params.as_object_mut() {
        object.insert(
            "callId".to_string(),
            Value::String(approval.call_id.to_string()),
        );
        if !approval.reason.is_empty() {
            object.insert("reason".to_string(), Value::String(approval.reason));
        }
    }
    let outcome = match shared
        .request_client("approval/request", params, APPROVAL_TIMEOUT)
        .await
    {
        Ok(value) => approval_outcome(&value),
        Err(_) => ApprovalOutcome::Unavailable,
    };
    let _ = core.respond_permission(approval.id, outcome);
}

fn approval_outcome(value: &Value) -> ApprovalOutcome {
    match value.get("outcome").and_then(Value::as_str) {
        Some("allowed-once" | "allowed_once" | "allow_once") => ApprovalOutcome::AllowedOnce,
        Some("allowed-always" | "allowed_always" | "allow_always") => {
            ApprovalOutcome::AllowedAlways
        }
        Some("rejected" | "deny") => ApprovalOutcome::Rejected,
        Some("cancelled" | "cancel") => ApprovalOutcome::Cancelled,
        _ => ApprovalOutcome::Unavailable,
    }
}

async fn close_all(shared: &Arc<Shared>) {
    let sessions = {
        let mut sessions = shared
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions
            .drain()
            .map(|(_, session)| session)
            .collect::<Vec<_>>()
    };
    for session in sessions {
        session.close().await;
    }
}

async fn handle_request(
    shared: &Arc<Shared>,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    match method {
        "initialize" => initialize(shared, params).await,
        "session/prompt" => session_prompt(shared, params).await,
        "session/resume" => session_resume(shared, params).await,
        "session/wait" => session_wait(shared, params).await,
        "session/cancel" => session_cancel(shared, params).await,
        "session/working-directory/get" => working_directory(shared, params).await,
        "session/working-directory/set" => set_working_directory(shared, params).await,
        "session/query" => session_query(shared, params).await,
        "sessions/query" => sessions_query(shared, params).await,
        "models/list" => models_list(shared, params).await,
        "models/select" => models_select(shared, params).await,
        "models/default/set" => models_default_set(shared, params).await,
        "session/model/get" => session_model_get(shared, params).await,
        "commands/list" => commands_list(shared, params).await,
        "commands/dispatch" => commands_dispatch(shared, params).await,
        "commands/reload" => commands_reload(shared, params).await,
        "plugins/reload" => plugins_reload(shared, params).await,
        "shutdown" => {
            shared.shutting_down.store(true, Ordering::SeqCst);
            close_all(shared).await;
            Ok(json!({}))
        }
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown AOX SDK method: {method}"),
        )),
    }
}

async fn initialize(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let _guard = shared.initializing.lock().await;
    if shared.shutting_down.load(Ordering::SeqCst) {
        return Err(RpcError::internal_error("SDK server is shutting down"));
    }
    if shared
        .factory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some()
    {
        return Err(RpcError::invalid_input("SDK server is already initialized"));
    }
    let cwd = initialize_cwd(&params, &shared.loader.process_cwd)?;
    let provider = required_string(&params, "provider")?;
    let model = required_string(&params, "model")?;
    let approval_requests = match params.get("approvalRequests") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(RpcError::invalid_input(
                "approvalRequests must be a boolean",
            ))
        }
    };
    let user_questions = match params.get("userQuestions") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(RpcError::invalid_input("userQuestions must be a boolean")),
    };
    let host_hooks = match params.get("hostHooks") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(RpcError::invalid_input("hostHooks must be a boolean")),
    };
    let bypass_ack = bypass_acknowledged(&params)?;
    let requested_mode = match params.get("permissionMode") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(parse_permission_mode(value)?),
        Some(_) => {
            return Err(RpcError::invalid_input(
                "permissionMode must be a permission mode string",
            ))
        }
    };
    let max_tokens = match params.get("maxTokens") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let tokens = value
                .as_u64()
                .filter(|tokens| *tokens > 0 && *tokens <= u64::from(u32::MAX))
                .ok_or_else(|| {
                    RpcError::invalid_input("maxTokens must be a positive 32-bit integer")
                })?;
            Some(tokens as u32)
        }
    };
    let reasoning_effort = match params.get("reasoningEffort") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let effort = value
                .as_str()
                .filter(|effort| !effort.is_empty())
                .ok_or_else(|| {
                    RpcError::invalid_input("reasoningEffort must be a non-empty string")
                })?
                .to_ascii_lowercase();
            if !matches!(effort.as_str(), "off" | "low" | "medium" | "high" | "max") {
                return Err(RpcError::invalid_input(
                    "reasoningEffort must be off, low, medium, high, or max",
                ));
            }
            Some(effort)
        }
    };
    if let Some(value) = params.get("capabilities") {
        if !value.is_null() && !value.is_object() {
            return Err(RpcError::invalid_input("capabilities must be an object"));
        }
    }
    let (config, trusted) = shared.loader.load(&cwd).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    let mut settings = shared.loader.settings(&config, &cwd, trusted);
    settings.bypass_acknowledged |= bypass_ack;
    if let Some(mode) = requested_mode {
        if mode == PermissionMode::BypassPermissions && !settings.bypass_acknowledged {
            return Err(RpcError::invalid_input(
                "bypass_permissions mode requires bypassAcknowledged: true",
            ));
        }
        if !settings.managed_policy.modes.allows(mode) {
            return Err(RpcError::invalid_input(format!(
                "the managed policy disables {} mode",
                mode.as_str()
            )));
        }
        settings.permission_mode = mode;
    }
    settings.provider = provider.clone();
    settings.model = model.clone();
    if let Some(max_tokens) = max_tokens {
        settings.max_output_tokens = max_tokens;
    }
    settings.reasoning_effort = reasoning_effort.clone().or(settings.reasoning_effort);
    if let Some(plan) = settings.provider_plan.clone() {
        if !plan.legacy {
            let selection = map_legacy_route(&plan, &provider, &model, reasoning_effort)?;
            if !settings.apply_catalog_selection(&selection) {
                return Err(RpcError::notice_invalid(&Notice::new(
                    ErrorCode::ModelNotFound,
                    "the selected route is not in the provider catalog",
                )));
            }
        }
    }
    if host_hooks {
        settings.hook_prompt_runner = Some(Arc::new(HostPromptHookRunner {
            writer: shared.writer.clone(),
            next_request: shared.next_request.clone(),
            pending: shared.host_pending.clone(),
        }));
    }
    provider_adapter(&settings).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    let session_root = shared.loader.session_root(&config, &cwd);
    let catalog = settings.provider_catalog.clone();
    let factory = Factory {
        cwd,
        session_root,
        settings,
        approval_requests,
        user_questions,
    };
    *shared
        .factory
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(factory);
    Ok(json!({
        "serverInfo": {
            "name": "aox-sdk-runtime",
            "version": env!("CARGO_PKG_VERSION")
        },
        "capabilities": {
            "commands": true,
            "hostHooks": true,
            "reload": true,
            "models": true
        },
        "catalog": catalog
    }))
}

fn initialize_cwd(params: &Value, base: &Path) -> Result<PathBuf, RpcError> {
    let raw = params
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("cwd is required"))?;
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        base.join(path)
    };
    let path = path
        .canonicalize()
        .map_err(|error| RpcError::invalid_input(format!("cwd cannot be resolved: {error}")))?;
    if !path.is_dir() {
        return Err(RpcError::invalid_input("cwd must be a directory"));
    }
    Ok(path)
}

fn required_string(params: &Value, field: &str) -> Result<String, RpcError> {
    params
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| RpcError::invalid_input(format!("{field} is required")))
}

fn map_legacy_route(
    plan: &aox_config::CatalogPlan,
    provider: &str,
    model: &str,
    effort: Option<String>,
) -> Result<aox_config::RouteSelectionConfig, RpcError> {
    let provider_id = if plan.providers.contains_key(provider) {
        provider.to_string()
    } else {
        let matches = plan
            .providers
            .iter()
            .filter(|(_, definition)| definition.kind == provider)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [id] => id.clone(),
            [] => {
                return Err(RpcError::notice_invalid(&Notice::new(
                    ErrorCode::ModelNotFound,
                    format!("no configured provider matches {provider}"),
                )))
            }
            _ => {
                return Err(RpcError::notice_invalid(&Notice::new(
                    ErrorCode::ModelNotFound,
                    format!("provider kind {provider} is ambiguous; send a provider id"),
                )))
            }
        }
    };
    let Some(definition) = plan.providers.get(&provider_id) else {
        return Err(RpcError::notice_invalid(&Notice::new(
            ErrorCode::ModelNotFound,
            format!("unknown provider {provider_id}"),
        )));
    };
    let model_key = if definition.models.contains_key(model) {
        model.to_string()
    } else {
        let matches = definition
            .models
            .iter()
            .filter(|(_, definition)| definition.model == model)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [key] => key.clone(),
            [] => {
                return Err(RpcError::notice_invalid(&Notice::new(
                    ErrorCode::ModelNotFound,
                    format!("no model in {provider_id} matches {model}"),
                )))
            }
            _ => {
                return Err(RpcError::notice_invalid(&Notice::new(
                    ErrorCode::ModelNotFound,
                    format!("model {model} is ambiguous; send a model key"),
                )))
            }
        }
    };
    Ok(aox_config::RouteSelectionConfig {
        provider: provider_id,
        model: model_key,
        reasoning_effort: effort,
    })
}

fn selection_error(error: aox_api::SelectionError) -> RpcError {
    RpcError::notice_invalid(&Notice::new(error.code(), error.to_string()))
}

fn selection_params(params: &Value) -> Result<ModelSelection, RpcError> {
    let provider = required_string(params, "provider")?;
    let model = required_string(params, "model")?;
    let reasoning_effort = match params.get("effort") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|effort| !effort.is_empty())
                .ok_or_else(|| RpcError::invalid_input("effort must be a non-empty string"))?
                .to_string(),
        ),
    };
    Ok(ModelSelection {
        provider,
        model,
        reasoning_effort,
    })
}

fn selected_session(shared: &Arc<Shared>, params: &Value) -> Result<Arc<Session>, RpcError> {
    if let Some(id) = params.get("sessionId").and_then(Value::as_str) {
        return shared
            .session(id)
            .ok_or_else(|| RpcError::invalid_input("unknown sessionId"));
    }
    let sessions = shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match sessions.len() {
        0 => Err(RpcError::invalid_input("no SDK session is open")),
        1 => Ok(sessions
            .values()
            .next()
            .cloned()
            .expect("one session exists")),
        _ => Err(RpcError::invalid_input(
            "sessionId is required when multiple sessions are open",
        )),
    }
}

async fn models_list(shared: &Arc<Shared>, _params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let (config, _trusted) = shared
        .loader
        .load(&factory.cwd)
        .map_err(|error| RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error)))?;
    let credentials = factory
        .settings
        .credentials
        .as_ref()
        .ok_or_else(|| RpcError::internal_error("the credential store is unavailable"))?;
    let catalog = aox_api::catalog_from_config(&config, credentials.as_ref()).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    serde_json::to_value(catalog).map_err(|error| RpcError::internal_error(error.to_string()))
}

async fn models_select(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let selection = selection_params(&params)?;
    let scope = params
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("session");
    if !matches!(scope, "session" | "default") {
        return Err(RpcError::invalid_input("scope must be session or default"));
    }
    let session = selected_session(shared, &params)?;
    if scope == "default" {
        let route = session
            .core
            .set_default_selection(selection)
            .map_err(selection_error)?;
        return Ok(json!({"default": route}));
    }
    let view = session
        .core
        .select_model(selection, SelectionSource::Sdk)
        .map_err(selection_error)?;
    let pending = view.pending;
    Ok(json!({"selection": view, "pending": pending}))
}

async fn models_default_set(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let selection = selection_params(&params)?;
    let session = selected_session(shared, &params)?;
    let route = session
        .core
        .set_default_selection(selection)
        .map_err(selection_error)?;
    Ok(json!({"default": route}))
}

async fn session_model_get(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let session = selected_session(shared, &params)?;
    Ok(json!(session.core.selection_view()))
}

async fn session_prompt(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let session_id = session_id(&params)?;
    if let Some(value) = params.get("timeZone") {
        if !value.is_string() {
            return Err(RpcError::invalid_input("timeZone must be a string"));
        }
    }
    let session = get_or_create_session(shared, &factory, &session_id).await?;
    let store = session.core.attachments();
    let workspace = session.core.working_directory();
    let content = prompt_content(
        params.get("contentBlocks"),
        Some(store.as_ref()),
        Some(std::path::Path::new(&workspace)),
    )?;
    let message = Message::new(MessageRole::User, MessageSource::User, content);
    let receipt = session.prompt(message).await?;
    Ok(json!({"messageId": receipt.to_string()}))
}

async fn session_query(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let session_id = session_id(&params)?;
    let session = get_or_create_session(shared, &factory, &session_id).await?;
    let store = session.core.attachments();
    let workspace = session.core.working_directory();
    let content = prompt_content(
        params.get("contentBlocks"),
        Some(store.as_ref()),
        Some(std::path::Path::new(&workspace)),
    )?;
    let message = Message::new(MessageRole::User, MessageSource::User, content);
    let prompt_id = message.id;
    session.prompt(message).await?;
    session.wait().await?;
    let view = session
        .core
        .conversation_view()
        .ok_or_else(|| RpcError::internal_error("session view is unavailable"))?;
    if let Some(error) = &view.last_error {
        return Err(RpcError::notice_internal(error));
    }
    if let Some(aox_api::TurnEndReason::Error { code, message }) = &view.last_turn_end {
        return Err(RpcError::notice_internal(&Notice::new(
            ErrorCode::parse(code).unwrap_or(ErrorCode::CoreRuntime),
            message.clone(),
        )));
    }
    let start = view
        .messages
        .iter()
        .position(|msg| msg.id == prompt_id)
        .map_or(0, |index| index.saturating_add(1));
    let text = view.messages[start..]
        .iter()
        .rev()
        .find(|msg| msg.role == MessageRole::Assistant)
        .map(Message::text)
        .unwrap_or_default();
    Ok(json!({"content": [{"type": "text", "text": text}]}))
}

async fn sessions_query(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let string = |key: &str| -> Result<Option<String>, RpcError> {
        match params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) if !value.trim().is_empty() => {
                Ok(Some(value.trim().to_string()))
            }
            Some(_) => Err(RpcError::invalid_input(format!(
                "{key} must be a non-empty string"
            ))),
        }
    };
    let limit = match params.get("limit") {
        None | Some(Value::Null) => 20,
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| (1..=200).contains(value))
            .ok_or_else(|| RpcError::invalid_input("limit must be between 1 and 200"))?,
    };
    let integer = |key: &str| -> Result<Option<i64>, RpcError> {
        match params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_i64()
                .map(Some)
                .ok_or_else(|| RpcError::invalid_input(format!("{key} must be an integer"))),
        }
    };
    let errors_only = match params.get("errorsOnly") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(RpcError::invalid_input("errorsOnly must be a boolean")),
    };
    let origin = match string("origin")?.as_deref() {
        None => None,
        Some("user") => Some(aox_session::SessionOrigin::User),
        Some("fork") => Some(aox_session::SessionOrigin::Fork),
        Some("subagent") => Some(aox_session::SessionOrigin::Subagent),
        Some(_) => {
            return Err(RpcError::invalid_input(
                "origin must be user, fork, or subagent",
            ))
        }
    };
    let store = JsonlSessionStore::new(factory.session_root.clone());
    let hits = store
        .query(&aox_session_jsonl::SessionQuery {
            text: string("text")?,
            cwd: string("cwd")?,
            model: string("model")?,
            provider: string("provider")?,
            title: string("title")?,
            tool: string("tool")?,
            since_ms: integer("sinceMs")?,
            until_ms: integer("untilMs")?,
            errors_only,
            origin,
            limit,
        })
        .map_err(|error| RpcError::internal_error(error.to_string()))?;
    let sessions = hits
        .iter()
        .map(|hit| {
            json!({
                "sessionId": hit.summary.id.to_string(),
                "cwd": hit.summary.cwd.clone(),
                "title": hit.summary.title.clone(),
                "createdAt": hit.summary.created_at,
                "updatedAt": hit.summary.updated_at,
                "snippet": hit.snippet.clone(),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"sessions": sessions}))
}

async fn session_resume(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let session_id = session_id(&params)?;
    let continue_interrupted = continue_interrupted(&params)?;
    let permission_mode = match params.get("permissionMode") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(parse_permission_mode(value)?),
        Some(_) => {
            return Err(RpcError::invalid_input(
                "permissionMode must be a permission mode string",
            ))
        }
    };
    let bypass_ack = bypass_acknowledged(&params)?;
    if permission_mode == Some(PermissionMode::BypassPermissions)
        && !bypass_ack
        && !factory.settings.bypass_acknowledged
    {
        return Err(RpcError::invalid_input(
            "bypass_permissions mode requires bypassAcknowledged: true",
        ));
    }
    let _guard = shared.creating.lock().await;
    if shared.session(&session_id).is_some() {
        return Err(RpcError::notice_invalid(&Notice::new(
            ErrorCode::InvalidInput,
            "SDK session is already open",
        )));
    }
    if shared.shutting_down.load(Ordering::SeqCst) {
        return Err(RpcError::internal_error("SDK server is shutting down"));
    }
    ensure_resume_workspace(&factory, &session_id).await?;
    let core = open_core(&factory, &session_id, permission_mode, bypass_ack, false).await?;
    let session = Session::start(
        shared.clone(),
        core,
        session_id,
        factory.approval_requests,
        factory.user_questions,
    );
    let continuation = if continue_interrupted {
        match session.core.continue_interrupted() {
            Ok(message) => message,
            Err(error) => {
                session.close().await;
                return Err(RpcError::core_failure(&error));
            }
        }
    } else {
        None
    };
    shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(session.id.clone(), session);
    let mut response = json!({});
    if let Some(message) = continuation {
        response["continuation"] = json!(message.to_string());
    }
    Ok(response)
}

fn continue_interrupted(params: &Value) -> Result<bool, RpcError> {
    match params.get("continueInterrupted") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(RpcError::invalid_input(
            "continueInterrupted must be a boolean",
        )),
    }
}

async fn session_wait(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    shared.factory()?;
    let session_id = session_id(&params)?;
    let session = shared
        .session(&session_id)
        .ok_or_else(|| RpcError::notice_invalid(&Notice::plain(ErrorCode::SessionNotFound)))?;
    session.wait().await?;
    Ok(json!({}))
}

async fn session_cancel(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    shared.factory()?;
    let session_id = session_id(&params)?;
    let keep_inbox = match params.get("keepInbox") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(RpcError::invalid_input("keepInbox must be a boolean")),
    };
    let session = shared
        .session(&session_id)
        .ok_or_else(|| RpcError::notice_invalid(&Notice::plain(ErrorCode::SessionNotFound)))?;
    session.cancel(keep_inbox).await?;
    Ok(json!({}))
}

async fn working_directory(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let session_id = session_id(&params)?;
    let session = get_or_create_session(shared, &factory, &session_id).await?;
    Ok(json!({"cwd": session.cwd()}))
}

async fn set_working_directory(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let session_id = session_id(&params)?;
    let path = required_string(&params, "path")?;
    let session = get_or_create_session(shared, &factory, &session_id).await?;
    let path = std::path::Path::new(&path);
    let trust = match params.get("trust") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(RpcError::invalid_input("trust must be a boolean")),
    };
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(&session.cwd()).join(path)
    };
    let result = if trust {
        session.core.set_working_directory_trusted(path)
    } else {
        session.core.set_working_directory(path)
    };
    let cwd = result.map_err(|error| RpcError::core_failure(&error))?;
    Ok(json!({"cwd": cwd}))
}

async fn get_or_create_session(
    shared: &Arc<Shared>,
    factory: &Factory,
    sdk_id: &str,
) -> Result<Arc<Session>, RpcError> {
    if let Some(session) = shared.session(sdk_id) {
        return Ok(session);
    }
    let _guard = shared.creating.lock().await;
    if let Some(session) = shared.session(sdk_id) {
        return Ok(session);
    }
    if shared.shutting_down.load(Ordering::SeqCst) {
        return Err(RpcError::internal_error("SDK server is shutting down"));
    }
    let core = open_core(factory, sdk_id, None, false, true).await?;
    let session = Session::start(
        shared.clone(),
        core,
        sdk_id.to_string(),
        factory.approval_requests,
        factory.user_questions,
    );
    shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(session.id.clone(), session.clone());
    Ok(session)
}

async fn ensure_resume_workspace(factory: &Factory, sdk_id: &str) -> Result<(), RpcError> {
    let session_id = local_session_id(sdk_id);
    let root = factory.session_root.clone();
    let cwd = factory.cwd.clone();
    tokio::task::spawn_blocking(move || {
        let store = JsonlSessionStore::new(root);
        let header = store
            .header(session_id)
            .map_err(|error| RpcError::core_failure(&CoreError::Store(error)))?;
        if header.origin == aox_api::SessionOrigin::Subagent || header.delegation_depth > 0 {
            return Err(RpcError::notice_invalid(&Notice::new(
                ErrorCode::InvalidInput,
                "subagent sessions cannot be resumed as SDK sessions",
            )));
        }
        if !aox_api::trust::same_workspace(Path::new(&header.cwd), &cwd) {
            return Err(RpcError::notice_invalid(&Notice::new(
                ErrorCode::InvalidInput,
                "resumed session belongs to a different workspace",
            )));
        }
        Ok(())
    })
    .await
    .map_err(|error| RpcError::internal_error(error.to_string()))?
}

async fn open_core(
    factory: &Factory,
    sdk_id: &str,
    mode: Option<PermissionMode>,
    bypass_acknowledged: bool,
    create: bool,
) -> Result<CoreHandle, RpcError> {
    let session_id = local_session_id(sdk_id);
    let settings = factory.settings(mode, bypass_acknowledged);
    let root = factory.session_root.clone();
    let cwd = factory.cwd.to_string_lossy().to_string();
    let builder = aox_api::RuntimeBuilder::new().with_questions(factory.user_questions);
    tokio::task::spawn_blocking(move || {
        if create {
            CoreHandle::create_local_with_builder(&root, session_id, cwd, &settings, builder)
        } else {
            CoreHandle::open_local_with_builder(&root, Some(session_id), cwd, &settings, builder)
        }
    })
    .await
    .map_err(|error| RpcError::internal_error(error.to_string()))?
    .map_err(core_error)
}

fn core_error(error: CoreError) -> RpcError {
    if error.notice().code() == ErrorCode::SessionAlreadyExists {
        return RpcError::notice_invalid(&Notice::new(
            ErrorCode::SessionAlreadyExists,
            "SDK session already exists; use session/resume",
        ));
    }
    RpcError::core_failure(&error)
}

fn local_session_id(sdk_id: &str) -> SessionId {
    sdk_id
        .parse::<SessionId>()
        .unwrap_or_else(|_| SessionId::from_seed(sdk_id))
}

fn session_id(params: &Value) -> Result<String, RpcError> {
    let id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| RpcError::invalid_input("sessionId is required"))?;
    if id.len() > 256 || id.chars().any(char::is_control) {
        return Err(RpcError::invalid_input(
            "sessionId is not a valid session name",
        ));
    }
    Ok(id.to_string())
}

fn prompt_content(
    value: Option<&Value>,
    store: Option<&aox_attachment::AttachmentStore>,
    workspace: Option<&std::path::Path>,
) -> Result<Vec<ContentBlock>, RpcError> {
    let blocks = value
        .and_then(Value::as_array)
        .ok_or_else(|| RpcError::invalid_input("contentBlocks must be an array"))?;
    if blocks.is_empty() {
        return Err(RpcError::invalid_input("contentBlocks must not be empty"));
    }
    let mut content = Vec::with_capacity(blocks.len());
    let mut visible = false;
    let mut attachments = 0usize;
    for block in blocks {
        let kind = block
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_input("content block is missing type"))?;
        match kind {
            "text" => {
                let text = block
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_input("text block is missing text"))?;
                visible |= !text.trim().is_empty();
                content.push(ContentBlock::text(text));
            }
            "image" => {
                let data = block
                    .get("data")
                    .and_then(Value::as_str)
                    .filter(|data| !data.is_empty())
                    .ok_or_else(|| RpcError::invalid_input("image block is missing data"))?;
                if data.len() > MAX_IMAGE_BASE64_BYTES {
                    return Err(RpcError::invalid_input(
                        "image block exceeds the 5 MiB attachment limit",
                    ));
                }
                let media_type = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .filter(|mime| supported_image_mime(mime))
                    .ok_or_else(|| {
                        RpcError::invalid_input("image block has an unsupported mimeType")
                    })?;
                attachments += 1;
                if let Some(store) = store {
                    use base64::Engine as _;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .map_err(|_| {
                            RpcError::invalid_input("image block is not canonical base64")
                        })?;
                    if base64::engine::general_purpose::STANDARD.encode(&bytes) != data {
                        return Err(RpcError::invalid_input(
                            "image block is not canonical base64",
                        ));
                    }
                    let name = block.get("name").and_then(Value::as_str);
                    let attachment = store
                        .save_image(&bytes, Some(media_type), name)
                        .map_err(|error| RpcError::invalid_input(error.to_string()))?;
                    content.push(ContentBlock::ImageRef { attachment });
                } else {
                    content.push(ContentBlock::Image {
                        source: data.to_string(),
                        media_type: media_type.to_string(),
                    });
                }
            }
            "file" => {
                let path = block
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|path| {
                        !path.is_empty()
                            && path.len() <= 4096
                            && !path.chars().any(char::is_control)
                    })
                    .ok_or_else(|| RpcError::invalid_input("file block has an invalid path"))?;
                let media_type = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .filter(|mime| !mime.is_empty() && !mime.contains(char::is_control))
                    .map(ToOwned::to_owned);
                attachments += 1;
                if let Some(store) = store {
                    let workspace = workspace.ok_or_else(|| {
                        RpcError::invalid_input("file block path is outside the workspace")
                    })?;
                    let canonical_candidate = resolve_workspace_path(
                        workspace,
                        path,
                        "file block path is outside the workspace",
                    )?;
                    match std::fs::read(&canonical_candidate) {
                        Ok(bytes) => {
                            let name = canonical_candidate.file_name().map_or_else(
                                || path.to_string(),
                                |value| value.to_string_lossy().to_string(),
                            );
                            let attachment = store
                                .save_file(&bytes, &name)
                                .map_err(|error| RpcError::invalid_input(error.to_string()))?;
                            content.push(ContentBlock::FileRef { attachment });
                        }
                        Err(error) => content.push(ContentBlock::text(format!(
                            "[file {path}: cannot read: {error}]"
                        ))),
                    }
                } else {
                    content.push(ContentBlock::File {
                        path: path.to_string(),
                        media_type,
                    });
                }
            }
            other => {
                return Err(RpcError::invalid_input(format!(
                    "unsupported prompt block: {other}"
                )))
            }
        }
    }
    if attachments > MAX_MEDIA_PER_REQUEST {
        return Err(RpcError::invalid_input(format!(
            "contentBlocks may contain at most {MAX_MEDIA_PER_REQUEST} attachments"
        )));
    }
    if !visible {
        return Err(RpcError::invalid_input(
            "prompt requires non-empty text alongside any attachments",
        ));
    }
    Ok(content)
}

fn bypass_acknowledged(params: &Value) -> Result<bool, RpcError> {
    for key in ["bypassAcknowledged", "allowDangerouslySkipPermissions"] {
        match params.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::Bool(value)) => return Ok(*value),
            Some(_) => {
                return Err(RpcError::invalid_input(format!("{key} must be a boolean")));
            }
        }
    }
    Ok(false)
}

fn parse_permission_mode(value: &str) -> Result<PermissionMode, RpcError> {
    match value {
        "auto" => Ok(PermissionMode::Auto),
        "default" => Ok(PermissionMode::Default),
        "accept_edits" | "acceptEdits" | "accept-edits" => Ok(PermissionMode::AcceptEdits),
        "plan" => Ok(PermissionMode::Plan),
        "bypass_permissions" | "bypassPermissions" | "bypass-permissions" => {
            Ok(PermissionMode::BypassPermissions)
        }
        "dont_ask" | "dontAsk" | "dont-ask" => Ok(PermissionMode::DontAsk),
        other => Err(RpcError::invalid_input(format!(
            "unsupported permissionMode: {other}"
        ))),
    }
}

async fn commands_list(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let commands = if let Some(id) = params.get("sessionId").and_then(Value::as_str) {
        let session = shared
            .session(id)
            .ok_or_else(|| RpcError::invalid_input("unknown session"))?;
        let prompts = session
            .core
            .mcp_prompts()
            .into_iter()
            .map(|prompt| aox_commands::McpPromptCommand {
                server: prompt.server,
                name: prompt.name,
                description: prompt.description,
            })
            .collect::<Vec<_>>();
        let assembly = session.core.assembly();
        let registry = CommandRegistry::discover_with_mcp_prompts_selected(
            Path::new(&session.core.working_directory()),
            session.core.diagnostics().workspace_trusted,
            &assembly.command_files,
            &assembly.skill_roots,
            &prompts,
            assembly.skill_selection.as_deref(),
        );
        registry
            .commands()
            .iter()
            .filter(|command| crate::commands::sdk_command(command))
            .map(crate::commands::describe)
            .collect::<Vec<_>>()
    } else {
        let registry = CommandRegistry::discover_with_contributions(
            &factory.cwd,
            factory.settings.trust_project,
            &aox_api::plugin_command_files(),
            &aox_api::plugin_skill_roots(),
        );
        registry
            .commands()
            .iter()
            .filter(|command| crate::commands::sdk_command(command))
            .map(crate::commands::describe)
            .collect::<Vec<_>>()
    };
    Ok(json!({"commands": commands}))
}

async fn commands_reload(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let id = session_id(&params)?;
    let session = shared
        .session(&id)
        .ok_or_else(|| RpcError::invalid_input("unknown session"))?;
    let prompts = session
        .core
        .mcp_prompts()
        .into_iter()
        .map(|prompt| aox_commands::McpPromptCommand {
            server: prompt.server,
            name: prompt.name,
            description: prompt.description,
        })
        .collect::<Vec<_>>();
    let assembly = session.core.assembly();
    let registry = CommandRegistry::discover_with_mcp_prompts_selected(
        Path::new(&session.core.working_directory()),
        session.core.diagnostics().workspace_trusted,
        &assembly.command_files,
        &assembly.skill_roots,
        &prompts,
        assembly.skill_selection.as_deref(),
    );
    let count = registry.commands().len();
    *session
        .commands
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = registry;
    Ok(json!({"commands": count}))
}

async fn commands_dispatch(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let factory = shared.factory()?;
    let session_id = session_id(&params)?;
    let name = required_string(&params, "name")?;
    let arguments = params
        .get("arguments")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let session = get_or_create_session(shared, &factory, &session_id).await?;
    let input = if arguments.is_empty() {
        format!("/{name}")
    } else {
        format!("/{name} {arguments}")
    };
    let parsed = session
        .commands
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .parse(&input);
    match parsed {
        ParsedCommand::Plan(args) => {
            let args = args.trim();
            if args.eq_ignore_ascii_case("off") {
                let mode = session.core.leave_plan_mode();
                return Ok(json!({
                    "kind": "native",
                    "command": "plan",
                    "permissionMode": mode.as_str()
                }));
            }
            session
                .core
                .try_set_permission_mode(PermissionMode::Plan)
                .map_err(|error| RpcError::core_failure(&error))?;
            if args.is_empty() {
                return Ok(json!({
                    "kind": "native",
                    "command": "plan",
                    "permissionMode": PermissionMode::Plan.as_str()
                }));
            }
            let message_id = session.prompt(Message::user(args)).await?;
            Ok(json!({"kind": "prompt", "messageId": message_id.to_string()}))
        }
        ParsedCommand::Goal(args) => {
            let command = aox_api::parse_goal_command(&args).map_err(RpcError::invalid_input)?;
            let goal = session
                .core
                .goal_command(command)
                .map_err(|error| RpcError::invalid_input(error.to_string()))?;
            Ok(json!({"kind": "native", "command": "goal", "goal": goal}))
        }
        ParsedCommand::Prompt(prompt) => {
            if !prompt.allowed_tools.is_empty() {
                session
                    .core
                    .grant_tools(&prompt.allowed_tools)
                    .map_err(|error| RpcError::core_failure(&error))?;
            }
            if prompt.model.is_some() || prompt.effort.is_some() {
                session
                    .core
                    .set_model_override(prompt.model.clone(), prompt.effort.clone())
                    .map_err(|error| RpcError::core_failure(&error))?;
            }
            let message_id = session.prompt(Message::user(prompt.text)).await?;
            Ok(json!({"kind": "prompt", "messageId": message_id.to_string()}))
        }
        ParsedCommand::Skill {
            name,
            text,
            allowed_tools,
            model,
            effort,
            fork,
            agent,
        } => {
            if fork {
                session
                    .core
                    .fork_skill(&name, &text, agent)
                    .map_err(|error| RpcError::core_failure(&error))?;
                return Ok(json!({
                    "kind": "skill",
                    "name": name,
                    "forked": true,
                }));
            }
            session
                .core
                .grant_tools(&allowed_tools)
                .map_err(|error| RpcError::core_failure(&error))?;
            if model.is_some() || effort.is_some() {
                session
                    .core
                    .set_model_override(model, effort)
                    .map_err(|error| RpcError::core_failure(&error))?;
            }
            session
                .core
                .record_skill(&name, &text)
                .map_err(|error| RpcError::core_failure(&error))?;
            let message_id = session.prompt(Message::user(text)).await?;
            Ok(json!({"kind": "prompt", "messageId": message_id.to_string()}))
        }
        ParsedCommand::McpPrompt {
            server,
            name,
            arguments,
        } => {
            session
                .core
                .invoke_mcp_prompt(&server, &name, &arguments)
                .map_err(|error| RpcError::core_failure(&error))?;
            Ok(json!({"kind": "mcp_prompt", "server": server, "name": name}))
        }
        ParsedCommand::Builtin {
            builtin: Builtin::Compact,
            ..
        } => {
            session
                .core
                .compact()
                .map_err(|error| RpcError::core_failure(&error))?;
            Ok(json!({"kind": "native", "command": "compact"}))
        }
        ParsedCommand::Builtin {
            builtin: Builtin::Rewind,
            ..
        } => {
            let restored = session
                .core
                .rewind_last_turn()
                .map_err(|error| RpcError::core_failure(&error))?;
            Ok(json!({"kind": "native", "command": "rewind", "restored": restored}))
        }
        ParsedCommand::Builtin {
            builtin: Builtin::Cancel,
            ..
        } => {
            session.cancel(false).await?;
            Ok(json!({"kind": "native", "command": "cancel"}))
        }
        _ => Err(RpcError::invalid_input(format!(
            "command is not available over the SDK: /{name}"
        ))),
    }
}

async fn plugins_reload(shared: &Arc<Shared>, _params: Value) -> Result<Value, RpcError> {
    let mut errors = Vec::new();
    let mut plugins = Vec::new();
    let mut plugin_servers = Vec::new();
    if let Some(registry) = aox_plugin::default_plugin_registry() {
        match registry.list() {
            Ok(installed) => {
                for plugin in installed {
                    plugins.push(json!({
                        "id": plugin.id,
                        "version": plugin.version,
                        "enabled": plugin.enabled
                    }));
                }
            }
            Err(error) => errors.push(error.to_string()),
        }
        match registry.server_configs_by_plugin() {
            Ok(configs) => plugin_servers = configs,
            Err(error) => errors.push(error.to_string()),
        }
    }
    let sessions = shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
        .cloned()
        .collect::<Vec<_>>();
    for session in &sessions {
        let assembly = session.core.assembly();
        let registry = CommandRegistry::discover_with_contributions(
            Path::new(&session.core.working_directory()),
            session.core.diagnostics().workspace_trusted,
            &assembly.command_files,
            &assembly.skill_roots,
        );
        *session
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = registry;
        for (plugin_id, server) in &plugin_servers {
            if !assembly
                .plugins
                .iter()
                .any(|selected| selected == plugin_id)
            {
                continue;
            }
            if let Err(error) = session.core.mcp_upsert_plugin_server(server.clone()) {
                errors.push(format!("{}: {error}", server.name));
            }
        }
    }
    Ok(json!({"plugins": plugins, "servers": plugin_servers.len(), "errors": errors}))
}

struct HostPromptHookRunner {
    writer: mpsc::Sender<Value>,
    next_request: Arc<AtomicU64>,
    pending: HostPending,
}

impl std::fmt::Debug for HostPromptHookRunner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostPromptHookRunner")
            .finish_non_exhaustive()
    }
}

impl aox_hooks::PromptHookRunner for HostPromptHookRunner {
    fn run(&self, model: Option<&str>, condition: &str, payload: &Value) -> Result<Value, String> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, sender);
        let frame = request(
            id,
            "hook/prompt",
            json!({
                "model": model,
                "condition": condition,
                "payload": payload
            }),
        );
        if self.writer.blocking_send(frame).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&id);
            return Err("SDK output is closed".to_string());
        }
        let result = receiver.recv_timeout(Duration::from_secs(30));
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(error.message),
            Err(_) => Err("host hook response timed out".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_outcomes_are_strict() {
        assert_eq!(
            approval_outcome(&json!({"outcome": "allowed-once"})),
            ApprovalOutcome::AllowedOnce
        );
        assert_eq!(
            approval_outcome(&json!({"outcome": "rejected"})),
            ApprovalOutcome::Rejected
        );
        assert_eq!(
            approval_outcome(&json!({"outcome": "cancelled"})),
            ApprovalOutcome::Cancelled
        );
        assert_eq!(
            approval_outcome(&json!({"outcome": "allowed-always"})),
            ApprovalOutcome::AllowedAlways
        );
        assert_eq!(
            approval_outcome(&json!({"outcome": "allow_always"})),
            ApprovalOutcome::AllowedAlways
        );
        assert_eq!(
            approval_outcome(&json!({"outcome": "unknown"})),
            ApprovalOutcome::Unavailable
        );
        assert_eq!(approval_outcome(&json!({})), ApprovalOutcome::Unavailable);
    }

    #[test]
    fn question_answers_are_validated_or_declined() {
        let question = aox_api::UserQuestion {
            id: "q1".to_string(),
            header: "Pick".to_string(),
            question: "Which?".to_string(),
            multi_select: false,
            options: vec![
                aox_api::UserQuestionOption {
                    label: "A".to_string(),
                    description: "first".to_string(),
                },
                aox_api::UserQuestionOption {
                    label: "B".to_string(),
                    description: "second".to_string(),
                },
            ],
        };
        let answered = json!({"answers": [{"id": "q1", "selected": ["A"]}]});
        assert!(matches!(
            question_outcome(&answered, std::slice::from_ref(&question)),
            aox_api::QuestionOutcome::Answered(_)
        ));
        assert!(matches!(
            question_outcome(&json!({"cancelled": true}), std::slice::from_ref(&question)),
            aox_api::QuestionOutcome::Cancelled
        ));
        let bad = json!({"answers": [{"id": "q1", "selected": ["Z"]}]});
        assert!(matches!(
            question_outcome(&bad, std::slice::from_ref(&question)),
            aox_api::QuestionOutcome::Unavailable
        ));
        assert!(matches!(
            question_outcome(&json!({"answers": []}), &[question]),
            aox_api::QuestionOutcome::Unavailable
        ));
    }

    #[tokio::test]
    async fn a_user_question_request_round_trips_answers() {
        let (writer, mut receiver) = mpsc::channel(8);
        let shared = Arc::new(Shared {
            writer,
            loader: Arc::new(Loader {
                config_path: None,
                trust_store: None,
                process_cwd: std::env::current_dir().unwrap(),
                trust_project: false,
            }),
            factory: Mutex::new(None),
            initializing: tokio::sync::Mutex::new(()),
            creating: tokio::sync::Mutex::new(()),
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            next_request: Arc::new(AtomicU64::new(1)),
            host_pending: Arc::new(Mutex::new(HashMap::new())),
            shutting_down: AtomicBool::new(false),
            closed: CancellationToken::new(),
        });
        let core = CoreHandle::mock().unwrap();
        let question = aox_api::QuestionView {
            call_id: aox_api::ToolCallId::new("call-q").unwrap(),
            intent: aox_api::QuestionIntent::Plain,
            detail: None,
            questions: vec![aox_api::UserQuestion {
                id: "q1".to_string(),
                header: "Pick".to_string(),
                question: "Which?".to_string(),
                multi_select: false,
                options: vec![
                    aox_api::UserQuestionOption {
                        label: "A".to_string(),
                        description: "first".to_string(),
                    },
                    aox_api::UserQuestionOption {
                        label: "B".to_string(),
                        description: "second".to_string(),
                    },
                ],
            }],
        };
        let task = tokio::spawn({
            let shared = shared.clone();
            async move { request_user_questions(shared, core, "session-1".to_string(), question).await }
        });
        let request = receiver.recv().await.unwrap();
        assert_eq!(request["method"], "user-questions/request");
        assert_eq!(request["params"]["callId"], "call-q");
        assert_eq!(request["params"]["questions"][0]["id"], "q1");
        let id = request["id"].as_u64().unwrap();
        let sender = shared
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id)
            .expect("pending question request");
        sender
            .send(Ok(json!({"answers": [{"id": "q1", "selected": ["A"]}]})))
            .unwrap();
        task.await.unwrap();
    }

    #[test]
    fn sdk_session_names_map_to_stable_local_ids() {
        assert_eq!(
            local_session_id("abc").to_string(),
            local_session_id("abc").to_string()
        );
        assert_ne!(local_session_id("abc"), local_session_id("abd"));
        let uuid = "018f4e2a-7b3c-7abc-8def-0123456789ab";
        assert_eq!(
            local_session_id(uuid).to_string(),
            uuid.parse::<SessionId>().unwrap().to_string()
        );
    }

    #[test]
    fn prompt_content_requires_visible_text() {
        assert!(prompt_content(
            Some(&json!([
                {"type": "text", "text": "hello"}
            ])),
            None,
            None
        )
        .is_ok());
        assert!(prompt_content(
            Some(&json!([
                {"type": "text", "text": " "}
            ])),
            None,
            None
        )
        .is_err());
        assert!(prompt_content(
            Some(&json!([
                {"type": "image", "data": "AA==", "mimeType": "image/png"}
            ])),
            None,
            None
        )
        .is_err());
        assert!(prompt_content(
            Some(&json!([
                {"type": "image", "data": "AA==", "mimeType": "image/png"},
                {"type": "text", "text": "what is this?"}
            ])),
            None,
            None
        )
        .is_ok());
        assert!(prompt_content(
            Some(&json!([
                {"type": "text", "text": "look"},
                {"type": "file", "path": "src/main.rs", "mimeType": "text/plain"}
            ])),
            None,
            None
        )
        .is_ok());
        assert!(prompt_content(
            Some(&json!([
                {"type": "text", "text": "look"},
                {"type": "file", "path": ""}
            ])),
            None,
            None
        )
        .is_err());
        let too_many = (0..=MAX_MEDIA_PER_REQUEST)
            .map(|_| json!({"type": "image", "data": "AA==", "mimeType": "image/png"}))
            .collect::<Vec<_>>();
        let mut blocks = vec![json!({"type": "text", "text": "look"})];
        blocks.extend(too_many);
        assert!(prompt_content(Some(&json!(blocks)), None, None).is_err());
    }

    #[test]
    fn permission_modes_accept_both_spellings() {
        assert_eq!(
            parse_permission_mode("acceptEdits").unwrap(),
            PermissionMode::AcceptEdits
        );
        assert_eq!(
            parse_permission_mode("bypass_permissions").unwrap(),
            PermissionMode::BypassPermissions
        );
        assert!(parse_permission_mode("yolo").is_err());
    }

    #[test]
    fn cwd_resolves_against_the_process_directory() {
        let base = tempfile::TempDir::new().unwrap();
        let resolved = initialize_cwd(&json!({"cwd": "."}), base.path()).unwrap();
        assert_eq!(resolved, base.path().canonicalize().unwrap());
        assert!(initialize_cwd(&json!({}), base.path()).is_err());
    }

    #[test]
    fn prompt_content_resolves_relative_files_against_workspace_not_cwd() {
        let workspace = tempfile::TempDir::new().unwrap();
        let store = aox_attachment::AttachmentStore::new(workspace.path().join("attachments"));
        std::fs::create_dir_all(workspace.path().join("notes")).unwrap();
        std::fs::write(workspace.path().join("notes/hello.txt"), "from-workspace").unwrap();

        let outside = tempfile::TempDir::new().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();

        let blocks = prompt_content(
            Some(&json!([
                {"type": "text", "text": "read"},
                {"type": "file", "path": "notes/hello.txt"}
            ])),
            Some(&store),
            Some(workspace.path()),
        )
        .unwrap();
        match &blocks[1] {
            ContentBlock::FileRef { attachment } => {
                assert_eq!(store.read_file(attachment).unwrap(), b"from-workspace");
            }
            other => panic!("expected FileRef, got {other:?}"),
        }

        assert!(prompt_content(
            Some(&json!([
                {"type": "text", "text": "read"},
                {"type": "file", "path": "../outside.txt"}
            ])),
            Some(&store),
            Some(workspace.path()),
        )
        .is_err());
    }

    #[tokio::test]
    async fn pump_events_forwards_stream_deltas_and_subagent_lifecycle() {
        let (writer, mut receiver) = mpsc::channel(16);
        let shared = Arc::new(Shared {
            writer,
            loader: Arc::new(Loader {
                config_path: None,
                trust_store: None,
                process_cwd: std::env::current_dir().unwrap(),
                trust_project: false,
            }),
            factory: Mutex::new(None),
            initializing: tokio::sync::Mutex::new(()),
            creating: tokio::sync::Mutex::new(()),
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            next_request: Arc::new(AtomicU64::new(1)),
            host_pending: Arc::new(Mutex::new(HashMap::new())),
            shutting_down: AtomicBool::new(false),
            closed: CancellationToken::new(),
        });
        let core = CoreHandle::mock().unwrap();
        let (tx, rx) = broadcast::channel(16);
        let state = Arc::new(Mutex::new(SessionState::default()));
        let notify = Arc::new(Notify::new());
        let closed = CancellationToken::new();
        let pump = tokio::spawn(pump_events(
            shared.clone(),
            core,
            "s-1".to_string(),
            false,
            false,
            rx,
            state,
            notify,
            closed.clone(),
        ));

        tx.send(CoreEvent::Stream(aox_api::StreamDelta::Text(
            "chunk".to_string(),
        )))
        .unwrap();
        let child_id = SessionId::new();
        tx.send(CoreEvent::Subagent(SubagentLifecycleEvent {
            action: "started".to_string(),
            child_id,
            name: "worker".to_string(),
            status: "running".to_string(),
            tool_uses: 0,
            duration_ms: 0,
        }))
        .unwrap();
        tx.send(CoreEvent::Subagent(SubagentLifecycleEvent {
            action: "completed".to_string(),
            child_id,
            name: "worker".to_string(),
            status: "completed".to_string(),
            tool_uses: 2,
            duration_ms: 42,
        }))
        .unwrap();

        let stream = receiver.recv().await.unwrap();
        assert_eq!(stream["method"], "session/stream");
        assert_eq!(stream["params"]["sessionId"], "s-1");
        assert_eq!(stream["params"]["delta"]["type"], "text");
        assert_eq!(stream["params"]["delta"]["data"], "chunk");

        let started = receiver.recv().await.unwrap();
        assert_eq!(started["method"], "subagent.started");
        assert_eq!(started["params"]["parentSessionId"], "s-1");
        assert_eq!(started["params"]["childSessionId"], child_id.to_string());

        let finished = receiver.recv().await.unwrap();
        assert_eq!(finished["method"], "subagent.finished");
        assert_eq!(finished["params"]["parentSessionId"], "s-1");
        assert_eq!(finished["params"]["childSessionId"], child_id.to_string());
        assert_eq!(finished["params"]["status"], "ok");
        assert_eq!(finished["params"]["toolUses"], 2);

        closed.cancel();
        pump.await.unwrap();
    }
}
