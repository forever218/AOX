use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aox_api::{
    list_sessions, AbortReason, AgentStatus, ApprovalId, ApprovalOutcome, ConversationView,
    CoreEvent, CoreHandle, ErrorCode, Message, MessageRole, MessageSource, ModelSelection, Notice,
    SelectionSource, SessionEventData, SessionId, SessionOrigin, StreamDelta, ToolCallId,
    ToolCardStatus, ToolCardView, TurnEndReason,
};
use aox_types::{
    model_context_window, supported_image_mime, ContentBlock, MessageId, TokenUsage,
    MAX_IMAGE_BASE64_BYTES, MAX_MEDIA_PER_REQUEST,
};
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use aox_adapter::{
    apply_mcp_servers, notification, parse_line, read_limited, request, resolve_workspace_path,
    result, Incoming, InflightRequests, Loader, RpcError, MAX_LINE_BYTES, METHOD_NOT_FOUND,
};

const MAX_REQUESTED_APPROVALS: usize = 256;
const PROMPT_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_OUTPUT_CHARS: usize = 8_000;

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
    let writer_task = tokio::spawn(writer_loop(receiver));
    let shared = Arc::new(Shared {
        writer,
        sessions: Mutex::new(HashMap::new()),
        pending: Mutex::new(HashMap::new()),
        inflight_requests: InflightRequests::new(),
        next_request: AtomicU64::new(1),
        loader,
        closed: CancellationToken::new(),
    });

    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let read = match read_limited(&mut reader, &mut buffer, MAX_LINE_BYTES).await {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                eprintln!("aox-acp: inbound frame exceeds the size limit");
                break;
            }
            Err(error) => return Err(error.into()),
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
                eprintln!("aox-acp: invalid JSON-RPC message: {parse_error:?}");
                continue;
            }
        };
        match incoming {
            Incoming::Request { id, method, params } => {
                if method == "$/cancel_request" {
                    handle_cancel_request(&shared, &params);
                    let _ = shared.send(result(&id, json!({}))).await;
                    continue;
                }
                let registered = shared.inflight_requests.register(&id);
                let shared = shared.clone();
                tokio::spawn(async move {
                    let Some((cancel_token, _guard)) = registered else {
                        let _ = shared
                            .send(aox_adapter::error(
                                &id,
                                &RpcError::internal_error("too many in-flight ACP requests"),
                            ))
                            .await;
                        return;
                    };
                    let response =
                        handle_request_cancellable(&shared, &method, params, cancel_token).await;
                    let value = match response {
                        Ok(value) => result(&id, value),
                        Err(rpc_error) => aox_adapter::error(&id, &rpc_error),
                    };
                    let _ = shared.send(value).await;
                });
            }
            Incoming::Notification { method, params } => {
                if method == "session/cancel" {
                    let shared = shared.clone();
                    tokio::spawn(async move {
                        handle_cancel(&shared, &params).await;
                    });
                } else if method == "$/cancel_request" {
                    handle_cancel_request(&shared, &params);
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
                }
            }
        }
    }

    shared.closed.cancel();
    shared.inflight_requests.cancel_all();
    shared.fail_pending();
    close_all(&shared).await;
    drop(shared);
    writer_task.abort();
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
}

struct Shared {
    writer: mpsc::Sender<Value>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>,
    inflight_requests: InflightRequests,
    next_request: AtomicU64,
    loader: Arc<Loader>,
    closed: CancellationToken,
}

impl Shared {
    async fn send(&self, value: Value) -> Result<(), RpcError> {
        self.writer
            .send(value)
            .await
            .map_err(|_| RpcError::internal_error("ACP output is closed"))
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
            return Err(RpcError::internal_error("ACP output is closed"));
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => Err(RpcError::internal_error("ACP client disconnected")),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
                Err(RpcError::internal_error("ACP client request timed out"))
            }
        }
    }

    fn fail_pending(&self) {
        let pending = std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for (_, sender) in pending {
            let _ = sender.send(Err(RpcError::internal_error("ACP connection closed")));
        }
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
    state: Arc<Mutex<SessionState>>,
    notify: Arc<Notify>,
    pump: Mutex<Option<JoinHandle<()>>>,
    closed: CancellationToken,
}

#[derive(Default)]
struct SessionState {
    generation: u64,
    prompt_pending: bool,
    prompt_message: Option<MessageId>,
    prompt_admitted: Option<u64>,
    last_turn_end: Option<TurnEndReason>,
    last_error: Option<Notice>,
    closed: bool,
}

impl Session {
    fn start(shared: Arc<Shared>, core: CoreHandle) -> Arc<Self> {
        let id = core.session_id().to_string();
        let state = Arc::new(Mutex::new(SessionState::default()));
        let notify = Arc::new(Notify::new());
        let closed = CancellationToken::new();
        let session = Arc::new(Self {
            id: id.clone(),
            core: core.clone(),
            state: state.clone(),
            notify: notify.clone(),
            pump: Mutex::new(None),
            closed: closed.clone(),
        });
        let events = core.subscribe();
        let pump = tokio::spawn(pump_events(shared, core, id, events, state, notify, closed));
        *session
            .pump
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(pump);
        session
    }

    async fn prompt(
        &self,
        message: Message,
        cancel: CancellationToken,
    ) -> Result<&'static str, RpcError> {
        if cancel.is_cancelled() {
            return Ok("cancelled");
        }
        let message_id = message.id;
        let before = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.closed {
                return Err(RpcError::notice_invalid(&Notice::plain(
                    ErrorCode::SessionClosed,
                )));
            }
            if state.prompt_pending {
                return Err(RpcError::notice_invalid(&Notice::new(
                    ErrorCode::InvalidInput,
                    "session already has a prompt in flight",
                )));
            }
            state.prompt_pending = true;
            state.prompt_message = Some(message_id);
            state.prompt_admitted = None;
            // Admission is serialized with close() under the same lock so a
            // prompt cannot be durably queued after the session was closed.
            if let Err(error) = self.core.submit_message(message) {
                state.prompt_pending = false;
                state.prompt_message = None;
                return Err(RpcError::notice_internal(&error.notice()));
            }
            state.generation
        };
        let outcome = tokio::select! {
            biased;
            res = tokio::time::timeout(PROMPT_TIMEOUT, self.wait_turn(before)) => res,
            _ = cancel.cancelled() => {
                self.cancel();
                match tokio::time::timeout(Duration::from_secs(5), self.wait_turn(before)).await {
                    Ok(settled) => Ok(settled),
                    Err(_) => Ok(Some((Some(TurnEndReason::Interrupted), None))),
                }
            }
        };
        self.finish_prompt(message_id);
        match outcome {
            Ok(Some((reason, error))) => match error {
                Some(error) => Err(RpcError::notice_internal(&error)),
                None => match reason {
                    Some(TurnEndReason::Error { code, message }) => {
                        Err(RpcError::notice_internal(&Notice::new(
                            ErrorCode::parse(&code).unwrap_or(ErrorCode::AcpPrompt),
                            message,
                        )))
                    }
                    other => Ok(stop_reason(other.as_ref())),
                },
            },
            Ok(None) => Err(RpcError::notice_internal(&Notice::plain(
                ErrorCode::SessionClosed,
            ))),
            Err(_) => {
                let _ = self.core.cancel(AbortReason::UserCancel, false);
                Err(RpcError::notice_internal(&Notice::plain(
                    ErrorCode::Timeout,
                )))
            }
        }
    }

    async fn wait_turn(&self, before: u64) -> Option<(Option<TurnEndReason>, Option<Notice>)> {
        loop {
            let notified = self.notify.notified();
            {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.generation > before {
                    return Some((state.last_turn_end.clone(), state.last_error.clone()));
                }
                if state.closed {
                    return None;
                }
            }
            notified.await;
        }
    }

    fn finish_prompt(&self, message_id: MessageId) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.prompt_message != Some(message_id) {
            return;
        }
        state.prompt_pending = false;
        state.prompt_message = None;
        state.prompt_admitted = None;
    }

    fn cancel(&self) {
        let queued = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.prompt_pending && state.prompt_admitted.is_none() {
                let id = state.prompt_message.take();
                state.prompt_pending = false;
                state.prompt_admitted = None;
                state.last_turn_end = Some(TurnEndReason::Interrupted);
                state.last_error = None;
                state.generation = state.generation.saturating_add(1);
                id
            } else {
                None
            }
        };
        if let Some(id) = queued {
            match self.core.remove_queued(id) {
                Ok(()) => self.notify.notify_waiters(),
                // The core claimed it between the check and the removal; the
                // prompt's turn is now running, so cancel that turn.
                Err(_) => {
                    let _ = self.core.cancel(AbortReason::UserCancel, false);
                }
            }
        } else {
            let _ = self.core.cancel(AbortReason::UserCancel, false);
        }
    }

    async fn close(&self) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.closed = true;
            state.prompt_pending = false;
            state.prompt_message = None;
            state.prompt_admitted = None;
        }
        self.closed.cancel();
        self.notify.notify_waiters();
        let _ = self.core.cancel(AbortReason::Disposed, false);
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
            eprintln!("aox-acp: core shutdown timed out");
        }
    }
}

async fn pump_events(
    shared: Arc<Shared>,
    core: CoreHandle,
    session_id: String,
    mut events: broadcast::Receiver<CoreEvent>,
    state: Arc<Mutex<SessionState>>,
    notify: Arc<Notify>,
    closed: CancellationToken,
) {
    let mut sent_messages: HashSet<MessageId> = core
        .initial_messages()
        .iter()
        .map(|message| message.id)
        .collect();
    let mut sent_tools: HashMap<ToolCallId, ToolCardView> = core
        .initial_tool_cards()
        .iter()
        .map(|card| (card.call_id.clone(), card.clone()))
        .collect();
    let mut requested_approvals: HashSet<ApprovalId> = HashSet::new();
    let mut requested_question: Option<aox_api::ToolCallId> = None;
    let mut streamed_text = String::new();
    let mut streamed_reasoning = String::new();
    let mut last_step_usage: Option<TokenUsage> = None;
    let mut last_usage: Option<TokenUsage> = None;
    loop {
        tokio::select! {
            _ = closed.cancelled() => break,
            event = events.recv() => match event {
                Ok(CoreEvent::Conversation(view)) => {
                    reconcile_conversation(
                        &shared,
                        &core,
                        &session_id,
                        &view,
                        &state,
                        &notify,
                        &mut sent_messages,
                        &mut sent_tools,
                        &mut requested_approvals,
                        &mut requested_question,
                        &mut streamed_text,
                        &mut streamed_reasoning,
                        &mut last_step_usage,
                        &mut last_usage,
                    )
                    .await;
                }
                Ok(CoreEvent::Question(question)) => {
                    let pending_question = question
                        .as_ref()
                        .map(|question| question.call_id.clone());
                    if pending_question != requested_question {
                        requested_question = pending_question;
                        if let Some(question) = question {
                            let shared = shared.clone();
                            let core = core.clone();
                            let session_id = session_id.clone();
                            tokio::spawn(async move {
                                request_user_question(shared, core, session_id, question).await;
                            });
                        }
                    }
                }
                Ok(CoreEvent::Status(AgentStatus::Idle)) => {
                    requested_approvals.clear();
                    streamed_text.clear();
                    streamed_reasoning.clear();
                }
                Ok(CoreEvent::Status(AgentStatus::Disposed)) => {
                    requested_approvals.clear();
                    streamed_text.clear();
                    streamed_reasoning.clear();
                    state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .closed = true;
                    shared
                        .sessions
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&session_id);
                    notify.notify_waiters();
                    break;
                }
                Ok(CoreEvent::Session(event)) => {
                    match &event.data {
                        SessionEventData::AssistantMessage {
                            usage: Some(usage), ..
                        } => {
                            if usage.total_tokens() > 0 {
                                last_step_usage = Some(*usage);
                            }
                        }
                        SessionEventData::CompactionSummary { .. } => {
                            last_step_usage = None;
                        }
                        SessionEventData::TurnEnd { .. } => {
                            requested_approvals.clear();
                            streamed_text.clear();
                            streamed_reasoning.clear();
                        }
                        SessionEventData::ModelSelectionChanged { source, .. }
                            if *source != SelectionSource::Acp =>
                        {
                            shared
                                .notify(
                                    "session/update",
                                    json!({
                                        "sessionId": session_id,
                                        "update": {
                                            "sessionUpdate": "config_option_update",
                                            "configOptions": config_options(&core),
                                        }
                                    }),
                                )
                                .await;
                        }
                        _ => {}
                    }
                }
                Ok(CoreEvent::Stream(delta)) => {
                    emit_stream_delta(
                        &shared,
                        &session_id,
                        delta,
                        &mut streamed_text,
                        &mut streamed_reasoning,
                    )
                    .await;
                }
                Ok(CoreEvent::Error(notice)) => {
                    let mut queued = None;
                    let mut resolved = false;
                    {
                        let mut state = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state.last_error = Some(notice.clone());
                        if notice.code() == ErrorCode::TurnLimit
                            && state.prompt_pending
                            && state.prompt_admitted.is_none()
                        {
                            // Resolve the prompt only if the pause is still in
                            // force and its message is still deferred; a submit
                            // may already have lifted the limit.
                            let still_queued = state.prompt_message.is_some_and(|id| {
                                core.queue().is_ok_and(|queue| {
                                    queue.next_turn.iter().any(|entry| entry.id == id)
                                })
                            });
                            if still_queued && core.turn_limited() {
                                queued = state.prompt_message.take();
                                state.prompt_pending = false;
                                state.prompt_admitted = None;
                                state.last_turn_end = Some(TurnEndReason::Error {
                                    code: notice.code().as_str().to_string(),
                                    message: notice.message_text(),
                                });
                                state.generation = state.generation.saturating_add(1);
                                resolved = true;
                            }
                        }
                    }
                    if let Some(id) = queued {
                        let _ = core.remove_queued(id);
                    }
                    if resolved {
                        notify.notify_waiters();
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .closed = true;
                    notify.notify_waiters();
                    break;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if core.status() == AgentStatus::Disposed {
                        state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .closed = true;
                        shared
                            .sessions
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove(&session_id);
                        notify.notify_waiters();
                        break;
                    }
                    if let Some(view) = core.conversation_view() {
                        reconcile_conversation(
                            &shared,
                            &core,
                            &session_id,
                            &view,
                            &state,
                            &notify,
                            &mut sent_messages,
                            &mut sent_tools,
                            &mut requested_approvals,
                            &mut requested_question,
                            &mut streamed_text,
                            &mut streamed_reasoning,
                            &mut last_step_usage,
                            &mut last_usage,
                        )
                        .await;
                    }
                }
            }
        }
    }
    requested_approvals.clear();
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_conversation(
    shared: &Arc<Shared>,
    core: &CoreHandle,
    session_id: &str,
    view: &ConversationView,
    state: &Arc<Mutex<SessionState>>,
    notify: &Arc<Notify>,
    sent_messages: &mut HashSet<MessageId>,
    sent_tools: &mut HashMap<ToolCallId, ToolCardView>,
    requested_approvals: &mut HashSet<ApprovalId>,
    requested_question: &mut Option<aox_api::ToolCallId>,
    streamed_text: &mut String,
    streamed_reasoning: &mut String,
    last_step_usage: &mut Option<TokenUsage>,
    last_usage: &mut Option<TokenUsage>,
) {
    let prompt_message = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .prompt_message;
    emit_messages(
        shared,
        session_id,
        view,
        sent_messages,
        prompt_message,
        streamed_text,
        streamed_reasoning,
    )
    .await;
    emit_tools(shared, session_id, view, sent_tools).await;
    let effective_usage = last_step_usage.unwrap_or(view.usage);
    if effective_usage.total_tokens() > 0 && last_usage.as_ref() != Some(&effective_usage) {
        *last_usage = Some(effective_usage);
        shared
            .notify(
                "session/update",
                json!({
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "usage_update",
                        "used": effective_usage.total_tokens(),
                        "size": session_context_window(core),
                    }
                }),
            )
            .await;
    }
    if let Some(approval) = &view.pending_approval {
        requested_approvals.retain(|existing| *existing == approval.id);
        if requested_approvals.len() >= MAX_REQUESTED_APPROVALS {
            requested_approvals.clear();
        }
        if requested_approvals.insert(approval.id) {
            let shared = shared.clone();
            let core = core.clone();
            let approval = approval.clone();
            let session_id = session_id.to_string();
            tokio::spawn(async move {
                request_permission(shared, core, session_id, approval).await;
            });
        }
    } else {
        requested_approvals.clear();
    }
    if view.status == AgentStatus::Idle {
        requested_approvals.clear();
        streamed_text.clear();
        streamed_reasoning.clear();
    }
    let pending_question = view
        .pending_question
        .as_ref()
        .map(|question| question.call_id.clone());
    if pending_question != *requested_question {
        *requested_question = pending_question;
        if let Some(question) = &view.pending_question {
            let shared = shared.clone();
            let core = core.clone();
            let question = question.clone();
            let session_id = session_id.to_string();
            tokio::spawn(async move {
                request_user_question(shared, core, session_id, question).await;
            });
        }
    }
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(message_id) = state.prompt_message {
        if state.prompt_admitted.is_none()
            && view.messages.iter().any(|message| message.id == message_id)
        {
            state.prompt_admitted = Some(state.generation);
        }
    }
    if view.status == AgentStatus::Idle && state.prompt_pending && state.prompt_admitted.is_some() {
        state.generation += 1;
        state.prompt_pending = false;
        state.prompt_message = None;
        state.prompt_admitted = None;
        state.last_turn_end = view.last_turn_end.clone();
        state.last_error = view.last_error.clone();
        drop(state);
        notify.notify_waiters();
    } else if view.status == AgentStatus::Idle
        && state.prompt_pending
        && state.prompt_admitted.is_none()
    {
        if let Some(message_id) = state.prompt_message {
            let still_queued = core
                .queue()
                .map(|queue| queue.next_turn.iter().any(|entry| entry.id == message_id))
                .unwrap_or(true);
            if !still_queued && core.status() != AgentStatus::Running {
                let error = Notice::plain(ErrorCode::AcpPrompt);
                state.generation += 1;
                state.prompt_pending = false;
                state.prompt_message = None;
                state.prompt_admitted = None;
                state.last_turn_end = Some(TurnEndReason::Error {
                    code: error.code().as_str().to_string(),
                    message: error.message_text(),
                });
                state.last_error = view.last_error.clone().or(Some(error));
                drop(state);
                notify.notify_waiters();
            }
        }
    }
}

async fn emit_stream_delta(
    shared: &Arc<Shared>,
    session_id: &str,
    delta: StreamDelta,
    streamed_text: &mut String,
    streamed_reasoning: &mut String,
) {
    let update = match delta {
        StreamDelta::Text(text) if !text.is_empty() => {
            streamed_text.push_str(&text);
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}
            })
        }
        StreamDelta::Reasoning(text) if !text.is_empty() => {
            streamed_reasoning.push_str(&text);
            json!({
                "sessionUpdate": "agent_thought_chunk",
                "content": {"type": "text", "text": text}
            })
        }
        StreamDelta::ToolProgress {
            call_id,
            tool,
            message,
        } => json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": call_id.to_string(),
            "status": "in_progress",
            "content": [{"type": "content", "content": {"type": "text", "text": format!("{tool}: {message}")}}]
        }),
        _ => return,
    };
    shared
        .notify(
            "session/update",
            json!({"sessionId": session_id, "update": update}),
        )
        .await;
}

fn session_context_window(core: &CoreHandle) -> u64 {
    let selection = core.selection_view();
    let current = selection.selected.as_ref().or(selection.last_used.as_ref());
    if let (Some(record), Some(catalog)) = (current, core.provider_catalog()) {
        if let Some(window) = catalog
            .providers
            .iter()
            .find(|provider| provider.id == record.provider_id)
            .and_then(|provider| {
                provider
                    .models
                    .iter()
                    .find(|model| model.key == record.model_key)
            })
            .map(|model| model.context_window)
        {
            return window;
        }
    }
    model_context_window(&core.diagnostics().model)
}

async fn emit_messages(
    shared: &Arc<Shared>,
    session_id: &str,
    view: &ConversationView,
    sent: &mut HashSet<MessageId>,
    prompt_message: Option<MessageId>,
    streamed_text: &mut String,
    streamed_reasoning: &mut String,
) {
    for message in view.messages.iter() {
        if !sent.insert(message.id) {
            continue;
        }
        let updates = if message.role == MessageRole::Assistant
            && matches!(message.source, MessageSource::Model { .. })
        {
            assistant_updates_with_stream(message, streamed_text, streamed_reasoning)
        } else {
            message_updates(message, prompt_message)
        };
        for update in updates {
            shared
                .notify(
                    "session/update",
                    json!({"sessionId": session_id, "update": update}),
                )
                .await;
        }
    }
}

fn assistant_updates_with_stream(
    message: &Message,
    streamed_text: &mut String,
    streamed_reasoning: &mut String,
) -> Vec<Value> {
    let mut updates = Vec::new();
    for block in &message.content {
        match block {
            ContentBlock::Text { text } if !text.is_empty() => {
                let remaining = consume_streamed_prefix(text, streamed_text);
                if !remaining.is_empty() {
                    updates.push(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": remaining}
                    }));
                }
            }
            ContentBlock::Reasoning { text, .. } if !text.is_empty() => {
                let remaining = consume_streamed_prefix(text, streamed_reasoning);
                if !remaining.is_empty() {
                    updates.push(json!({
                        "sessionUpdate": "agent_thought_chunk",
                        "content": {"type": "text", "text": remaining}
                    }));
                }
            }
            _ => {}
        }
    }
    updates
}

fn consume_streamed_prefix<'a>(full: &'a str, streamed: &mut String) -> &'a str {
    if streamed.is_empty() {
        return full;
    }
    if let Some(rest) = full.strip_prefix(streamed.as_str()) {
        streamed.clear();
        return rest;
    }
    streamed.clear();
    full
}

fn message_updates(message: &Message, prompt_message: Option<MessageId>) -> Vec<Value> {
    let plugin = match &message.source {
        MessageSource::Plugin { name } if name == "aox.subagent" => true,
        // Internal context and other plugin-authored rows are not agent output.
        MessageSource::Plugin { .. } => return Vec::new(),
        // A committed runtime change is host state, not user input.
        MessageSource::WorkingDirectory => return Vec::new(),
        _ => false,
    };
    if message.role == MessageRole::User && !plugin {
        if Some(message.id) == prompt_message {
            return Vec::new();
        }
        return message
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } if !text.is_empty() => Some(json!({
                    "sessionUpdate": "user_message_chunk",
                    "content": {"type": "text", "text": text}
                })),
                _ => None,
            })
            .collect();
    }
    if message.role != MessageRole::Assistant && !plugin {
        return Vec::new();
    }
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } if !text.is_empty() => Some(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}
            })),
            ContentBlock::Reasoning { text, .. }
                if !text.is_empty() && message.role == MessageRole::Assistant =>
            {
                Some(json!({
                    "sessionUpdate": "agent_thought_chunk",
                    "content": {"type": "text", "text": text}
                }))
            }
            _ => None,
        })
        .collect()
}

async fn emit_tools(
    shared: &Arc<Shared>,
    session_id: &str,
    view: &ConversationView,
    sent: &mut HashMap<ToolCallId, ToolCardView>,
) {
    for card in view.tool_cards.iter() {
        match sent.get(&card.call_id) {
            Some(previous) if previous == card => continue,
            Some(_) => {
                let mut update = json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": card.call_id.to_string(),
                    "status": tool_status(card.status),
                });
                if let Some(content) = tool_content(card) {
                    update["content"] = content;
                }
                shared
                    .notify(
                        "session/update",
                        json!({"sessionId": session_id, "update": update}),
                    )
                    .await;
            }
            None => {
                let update = json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": card.call_id.to_string(),
                    "title": card.name,
                    "kind": tool_kind(&card.name),
                    "status": tool_status(card.status),
                    "rawInput": card.input,
                });
                shared
                    .notify(
                        "session/update",
                        json!({"sessionId": session_id, "update": update}),
                    )
                    .await;
            }
        }
        sent.insert(card.call_id.clone(), card.clone());
    }
}

async fn request_permission(
    shared: Arc<Shared>,
    core: CoreHandle,
    session_id: String,
    approval: aox_api::ApprovalView,
) {
    let params = json!({
        "sessionId": session_id,
        "toolCall": {
            "toolCallId": approval.call_id.to_string(),
            "title": approval.tool_name,
            "kind": tool_kind(&approval.tool_name),
            "status": "pending",
            "rawInput": approval.input,
        },
        "options": [
            {"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"},
            {"optionId": "allow_always", "name": "Always allow", "kind": "allow_always"},
            {"optionId": "reject_once", "name": "Reject", "kind": "reject_once"}
        ]
    });
    let outcome = ask_client_permission(&shared, params).await;
    let _ = core.respond_permission(approval.id, outcome);
}

async fn ask_client_permission(shared: &Arc<Shared>, params: Value) -> ApprovalOutcome {
    match shared
        .request_client("session/request_permission", params, PERMISSION_TIMEOUT)
        .await
    {
        Ok(value) => permission_outcome(&value),
        Err(_) => ApprovalOutcome::Unavailable,
    }
}

/// AOX extension: structured user questions over the ACP reverse channel.
/// Clients that do not implement it fail the request, which resolves as
/// unavailable.
async fn request_user_question(
    shared: Arc<Shared>,
    core: CoreHandle,
    session_id: String,
    question: aox_api::QuestionView,
) {
    let params = json!({
        "sessionId": session_id,
        "toolCallId": question.call_id.to_string(),
        "intent": question.intent,
        "detail": question.detail,
        "questions": question.questions,
    });
    let outcome = match shared
        .request_client("session/request_user_question", params, PERMISSION_TIMEOUT)
        .await
    {
        Ok(value) => question_outcome(&value, &question.questions),
        Err(_)
            if matches!(
                question.intent,
                aox_api::QuestionIntent::PlanReview | aox_api::QuestionIntent::Approval
            ) =>
        {
            fallback_question_via_permission(&shared, &session_id, &question).await
        }
        Err(_) => aox_api::QuestionOutcome::Unavailable,
    };
    let _ = core.respond_question(question.call_id, outcome);
}

async fn fallback_question_via_permission(
    shared: &Arc<Shared>,
    session_id: &str,
    question: &aox_api::QuestionView,
) -> aox_api::QuestionOutcome {
    let title = question
        .questions
        .first()
        .map_or("Confirm action", |q| q.question.as_str());
    let params = json!({
        "sessionId": session_id,
        "toolCall": {
            "toolCallId": question.call_id.to_string(),
            "title": title,
            "kind": "other",
            "status": "pending",
            "rawInput": {
                "intent": question.intent,
                "detail": question.detail,
                "questions": question.questions,
            },
        },
        "options": [
            {"optionId": "allow_once", "name": "Approve", "kind": "allow_once"},
            {"optionId": "reject_once", "name": "Reject", "kind": "reject_once"}
        ]
    });
    match ask_client_permission(shared, params).await {
        ApprovalOutcome::AllowedOnce | ApprovalOutcome::AllowedAlways => {
            let answers = question
                .questions
                .iter()
                .map(|q| aox_api::UserAnswer {
                    id: q.id.clone(),
                    selected: q
                        .options
                        .first()
                        .map(|opt| vec![opt.label.clone()])
                        .unwrap_or_default(),
                    custom: None,
                })
                .collect();
            let batch = aox_api::UserAnswerBatch { answers };
            if batch.validate(&question.questions).is_ok() {
                aox_api::QuestionOutcome::Answered(batch)
            } else {
                aox_api::QuestionOutcome::Unavailable
            }
        }
        ApprovalOutcome::Rejected => {
            let answers: Vec<aox_api::UserAnswer> = question
                .questions
                .iter()
                .filter_map(|q| {
                    q.options.get(1).map(|opt| aox_api::UserAnswer {
                        id: q.id.clone(),
                        selected: vec![opt.label.clone()],
                        custom: None,
                    })
                })
                .collect();
            if answers.len() == question.questions.len() {
                let batch = aox_api::UserAnswerBatch { answers };
                if batch.validate(&question.questions).is_ok() {
                    return aox_api::QuestionOutcome::Answered(batch);
                }
            }
            aox_api::QuestionOutcome::Cancelled
        }
        ApprovalOutcome::Cancelled => aox_api::QuestionOutcome::Cancelled,
        ApprovalOutcome::Unavailable => aox_api::QuestionOutcome::Unavailable,
    }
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

fn permission_outcome(value: &Value) -> ApprovalOutcome {
    let Some(outcome) = value.get("outcome").and_then(Value::as_object) else {
        return ApprovalOutcome::Unavailable;
    };
    match outcome.get("outcome").and_then(Value::as_str) {
        Some("cancelled") => ApprovalOutcome::Cancelled,
        Some("selected") => match outcome.get("optionId").and_then(Value::as_str) {
            Some("allow_once") => ApprovalOutcome::AllowedOnce,
            Some("allow_always") => ApprovalOutcome::AllowedAlways,
            _ => ApprovalOutcome::Rejected,
        },
        _ => ApprovalOutcome::Unavailable,
    }
}

fn tool_status(status: ToolCardStatus) -> &'static str {
    match status {
        ToolCardStatus::Running => "in_progress",
        ToolCardStatus::Succeeded => "completed",
        ToolCardStatus::Failed | ToolCardStatus::Denied | ToolCardStatus::Aborted => "failed",
    }
}

fn tool_kind(name: &str) -> &'static str {
    match name {
        "read_file" | "list_dir" => "read",
        "glob" | "grep" => "search",
        "write_file" | "edit_file" => "edit",
        "shell" => "execute",
        _ => "other",
    }
}

fn tool_content(card: &ToolCardView) -> Option<Value> {
    let text = card
        .error
        .as_ref()
        .map(|error| format!("{}: {}", error.code, error.message))
        .or_else(|| (!card.output.is_empty()).then(|| truncate(&card.output, MAX_OUTPUT_CHARS)))?;
    Some(json!([{"type": "content", "content": {"type": "text", "text": text}}]))
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push_str("\n...[truncated]");
    out
}

fn stop_reason(reason: Option<&TurnEndReason>) -> &'static str {
    match reason {
        Some(TurnEndReason::Completed | TurnEndReason::Forked) | None => "end_turn",
        Some(TurnEndReason::MaxTokens) => "max_tokens",
        Some(TurnEndReason::MaxSteps | TurnEndReason::MaxTurns) => "max_turn_requests",
        Some(TurnEndReason::Interrupted | TurnEndReason::Aborted { .. }) => "cancelled",
        Some(TurnEndReason::Blocked { .. } | TurnEndReason::Error { .. }) => "refusal",
    }
}

async fn handle_cancel(shared: &Shared, params: &Value) {
    let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
        return;
    };
    if let Some(session) = shared.session(session_id) {
        session.cancel();
    }
}

fn handle_cancel_request(shared: &Shared, params: &Value) {
    if let Some(id) = params.get("id").or_else(|| params.get("requestId")) {
        shared.inflight_requests.cancel(id);
        return;
    }
    if let Some(session_id) = params.get("sessionId").and_then(Value::as_str) {
        if let Some(session) = shared.session(session_id) {
            session.cancel();
        }
    }
}

async fn handle_request_cancellable(
    shared: &Arc<Shared>,
    method: &str,
    params: Value,
    cancel: CancellationToken,
) -> Result<Value, RpcError> {
    if method == "session/prompt" {
        return session_prompt(shared, params, cancel).await;
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(RpcError::cancelled("request cancelled")),
        response = handle_request(shared, method, params) => response,
    }
}

async fn handle_request(
    shared: &Arc<Shared>,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    match method {
        "initialize" => Ok(initialize_result()),
        "authenticate" => Ok(json!({})),
        "session/new" => session_new(shared, params).await,
        "session/list" => session_list(shared, params).await,
        "session/load" => session_load(shared, params).await,
        "session/resume" => session_resume(shared, params).await,
        "session/close" => session_close(shared, params).await,
        "session/prompt" => session_prompt(shared, params, CancellationToken::new()).await,
        "session/cancel" => {
            handle_cancel(shared, &params).await;
            Ok(json!({}))
        }
        "$/cancel_request" => {
            handle_cancel_request(shared, &params);
            Ok(json!({}))
        }
        "session/set_mode" => set_session_mode(shared, params).await,
        "session/set_config_option" => set_session_config(shared, params).await,
        "session/set_working_directory" => set_working_directory(shared, params).await,
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown ACP method: {method}"),
        )),
    }
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "promptCapabilities": {
                "image": true,
                "audio": false,
                "embeddedContext": true
            },
            "mcpCapabilities": {"http": true, "sse": false},
            "sessionCapabilities": {
                "close": {},
                "list": {},
                "resume": {},
                "load": {}
            }
        },
        "authMethods": []
    })
}

async fn session_new(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let additional = additional_directories(&params)?;
    let bypass_ack = bypass_acknowledged(&params)?;
    let cwd = required_cwd(&params)?;
    let (config, trusted) = shared.loader.load(&cwd).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    let mut settings = shared.loader.settings(&config, &cwd, trusted);
    settings.bypass_acknowledged |= bypass_ack;
    apply_mcp_servers(&mut settings, params.get("mcpServers"), "ACP")
        .map_err(RpcError::invalid_input)?;
    let root = shared.loader.session_root(&config, &cwd);
    let cwd_text = cwd.to_string_lossy().to_string();
    let core = tokio::task::spawn_blocking(move || {
        CoreHandle::open_local(&root, None, cwd_text, &settings)
    })
    .await
    .map_err(|error| RpcError::internal_error(error.to_string()))?
    .map_err(|error| RpcError::core_failure(&error))?;
    // Subscribe before the durable grant so its events reach the pump, and
    // close the session if the grant fails so no half-configured session
    // remains reachable.
    let session = Session::start(shared.clone(), core.clone());
    if let Err(error) = apply_additional_directories(&core, &additional) {
        session.close().await;
        return Err(error);
    }
    let id = session.id.clone();
    let modes = modes_response(&core);
    let config_options = config_options(&core);
    shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.clone(), session);
    Ok(json!({
        "sessionId": id,
        "modes": modes,
        "configOptions": config_options
    }))
}

fn config_options(core: &CoreHandle) -> Value {
    let catalog = core.provider_catalog();
    let selection = core.selection_view();
    let current = selection.selected.as_ref().or(selection.last_used.as_ref());
    let current_model = current
        .map(|record| format!("{}/{}", record.provider_id, record.model_key))
        .or_else(|| {
            catalog
                .as_ref()
                .and_then(|catalog| catalog.default.as_ref())
                .map(|default| format!("{}/{}", default.provider, default.model))
        });
    let mut model_options = Vec::new();
    if let Some(catalog) = &catalog {
        for provider in &catalog.providers {
            for model in &provider.models {
                model_options.push(json!({
                    "value": format!("{}/{}", provider.id, model.key),
                    "name": format!("{} / {}", provider.display_name, model.display_name),
                    "description": model.status
                }));
            }
        }
    }
    let effort_current = current
        .and_then(|record| record.reasoning_effort.clone())
        .or_else(|| {
            catalog
                .as_ref()
                .and_then(|catalog| catalog.default.as_ref())
                .and_then(|default| default.reasoning_effort.clone())
        });
    let effort_choices = current
        .and_then(|record| {
            catalog.as_ref().and_then(|catalog| {
                catalog
                    .providers
                    .iter()
                    .find(|provider| provider.id == record.provider_id)
                    .and_then(|provider| {
                        provider
                            .models
                            .iter()
                            .find(|model| model.key == record.model_key)
                    })
                    .map(|model| model.reasoning_efforts.clone())
            })
        })
        .unwrap_or_default()
        .into_iter()
        .map(|effort| json!({"value": effort, "name": effort}))
        .collect::<Vec<_>>();
    json!([
        {
            "id": "model",
            "name": "Model",
            "type": "select",
            "category": "model",
            "currentValue": current_model,
            "options": model_options
        },
        {
            "id": "reasoning_effort",
            "name": "Reasoning effort",
            "type": "select",
            "category": "thought_level",
            "currentValue": effort_current,
            "options": effort_choices
        }
    ])
}

fn model_value(value: &Value) -> Result<ModelSelection, RpcError> {
    if let Some(text) = value.as_str() {
        let (provider, model) = text.split_once('/').ok_or_else(|| {
            RpcError::invalid_input("model value must be provider/model or an object")
        })?;
        if provider.is_empty() || model.is_empty() {
            return Err(RpcError::invalid_input(
                "model value must be provider/model or an object",
            ));
        }
        return Ok(ModelSelection {
            provider: provider.to_string(),
            model: model.to_string(),
            reasoning_effort: None,
        });
    }
    let object = value.as_object().ok_or_else(|| {
        RpcError::invalid_input("model value must be provider/model or an object")
    })?;
    let provider = object
        .get("provider")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RpcError::invalid_input("model value provider is required"))?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RpcError::invalid_input("model value model is required"))?;
    let reasoning_effort = match object
        .get("effort")
        .or_else(|| object.get("reasoningEffort"))
    {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| RpcError::invalid_input("model effort must be a string"))?
                .to_string(),
        ),
    };
    Ok(ModelSelection {
        provider: provider.to_string(),
        model: model.to_string(),
        reasoning_effort,
    })
}

async fn set_session_config(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("sessionId is required"))?;
    let session = shared
        .session(session_id)
        .ok_or_else(|| RpcError::invalid_input("unknown sessionId"))?;
    let Some(config_id) = params.get("configId").and_then(Value::as_str) else {
        // Old clients send only modeId (or value) here; keep that alias.
        return set_session_mode(shared, params).await;
    };
    match config_id {
        "model" => {
            let value = params
                .get("value")
                .ok_or_else(|| RpcError::invalid_input("value is required"))?;
            let selection = model_value(value)?;
            let view = session
                .core
                .select_model(selection, SelectionSource::Acp)
                .map_err(|error| {
                    RpcError::notice_invalid(&Notice::new(error.code(), error.to_string()))
                })?;
            let current_options = config_options(&session.core);
            shared
                .notify(
                    "session/update",
                    json!({
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "config_option_update",
                            "configOptions": current_options,
                        }
                    }),
                )
                .await;
            Ok(json!({
                "configId": "model",
                "selection": view,
                "configOptions": config_options(&session.core),
            }))
        }
        "reasoning_effort" => {
            let effort = params
                .get("value")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| RpcError::invalid_input("value is required"))?;
            let current = session
                .core
                .selection_view()
                .selected
                .or(session.core.selection_view().last_used)
                .ok_or_else(|| RpcError::invalid_input("select a model before an effort"))?;
            let selection = ModelSelection {
                provider: current.provider_id,
                model: current.model_key,
                reasoning_effort: Some(effort.to_string()),
            };
            let view = session
                .core
                .select_model(selection, SelectionSource::Acp)
                .map_err(|error| {
                    RpcError::notice_invalid(&Notice::new(error.code(), error.to_string()))
                })?;
            let current_options = config_options(&session.core);
            shared
                .notify(
                    "session/update",
                    json!({
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "config_option_update",
                            "configOptions": current_options,
                        }
                    }),
                )
                .await;
            Ok(json!({
                "configId": "reasoning_effort",
                "selection": view,
                "configOptions": config_options(&session.core),
            }))
        }
        other => Err(RpcError::invalid_input(format!(
            "unknown config id: {other}"
        ))),
    }
}

async fn set_session_mode(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("sessionId is required"))?;
    let session = shared
        .session(session_id)
        .ok_or_else(|| RpcError::invalid_input("unknown sessionId"))?;
    let value = params
        .get("modeId")
        .or_else(|| params.get("value"))
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("modeId is required"))?;
    let mode = aox_types::PermissionMode::parse(value)
        .ok_or_else(|| RpcError::invalid_input(format!("unknown permission mode: {value}")))?;
    let bypass_ack = bypass_acknowledged(&params)?;
    session
        .core
        .try_set_permission_mode_acknowledged(mode, bypass_ack)
        .map_err(|error| RpcError::core_failure(&error))?;
    Ok(json!({"modeId": mode.as_str()}))
}

fn bypass_acknowledged(params: &Value) -> Result<bool, RpcError> {
    for key in [
        "bypassAcknowledged",
        "acknowledged",
        "allowDangerouslySkipPermissions",
    ] {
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

async fn set_working_directory(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("sessionId is required"))?;
    let session = shared
        .session(session_id)
        .ok_or_else(|| RpcError::invalid_input("unknown sessionId"))?;
    let path = params
        .get("cwd")
        .or_else(|| params.get("path"))
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| RpcError::invalid_input("cwd is required"))?;
    let trust = match params.get("trust") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(RpcError::invalid_input("trust must be a boolean")),
    };
    let path = std::path::Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(&session.core.working_directory()).join(path)
    };
    let result = if trust {
        session.core.set_working_directory_trusted(path)
    } else {
        session.core.set_working_directory(path)
    };
    let cwd = result.map_err(|error| RpcError::core_failure(&error))?;
    Ok(json!({"cwd": cwd}))
}

fn modes_response(core: &CoreHandle) -> Value {
    use aox_types::PermissionMode;
    let current = core.permission_mode();
    let modes = [
        PermissionMode::Auto,
        PermissionMode::Default,
        PermissionMode::AcceptEdits,
        PermissionMode::Plan,
        PermissionMode::DontAsk,
        PermissionMode::BypassPermissions,
    ];
    json!({
        "currentModeId": current.as_str(),
        "availableModes": modes
            .into_iter()
            .filter(|mode| core.mode_allowed(*mode))
            .map(|mode| json!({
                "id": mode.as_str(),
                "name": mode.as_str()
            }))
            .collect::<Vec<_>>()
    })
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

/// Host-supplied additional roots. ACP hosts are trusted clients, so these
/// are granted durable trust the same way the session cwd is.
fn additional_directories(params: &Value) -> Result<Vec<PathBuf>, RpcError> {
    let Some(directories) = params.get("additionalDirectories") else {
        return Ok(Vec::new());
    };
    let Some(directories) = directories.as_array() else {
        return Err(RpcError::invalid_input(
            "additionalDirectories must be an array",
        ));
    };
    let mut roots = Vec::new();
    for directory in directories {
        let Some(directory) = directory.as_str() else {
            return Err(RpcError::invalid_input(
                "additionalDirectories entries must be strings",
            ));
        };
        let path = PathBuf::from(directory);
        if !path.is_absolute() {
            return Err(RpcError::invalid_input(format!(
                "additional directory is not absolute: {directory}"
            )));
        }
        roots.push(path);
    }
    Ok(roots)
}

fn apply_additional_directories(core: &CoreHandle, roots: &[PathBuf]) -> Result<(), RpcError> {
    if roots.is_empty() {
        return Ok(());
    }
    core.set_additional_directories_trusted(roots)
        .map_err(|error| RpcError::notice_invalid(&error.notice()))?;
    Ok(())
}

async fn session_load(shared: &Arc<Shared>, mut params: Value) -> Result<Value, RpcError> {
    if params.get("sessionId").and_then(Value::as_str).is_none() {
        return Err(RpcError::invalid_input("sessionId is required"));
    }
    if let Some(object) = params.as_object_mut() {
        object
            .entry("continueInterrupted".to_string())
            .or_insert_with(|| json!(false));
    }
    open_session(shared, params, true).await
}

async fn session_resume(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    open_session(shared, params, false).await
}

async fn open_session(
    shared: &Arc<Shared>,
    params: Value,
    replay_history: bool,
) -> Result<Value, RpcError> {
    let additional = additional_directories(&params)?;
    let continue_interrupted = continue_interrupted(&params)?;
    let raw_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("sessionId is required"))?;
    let id = raw_id
        .parse::<SessionId>()
        .map_err(|error| RpcError::invalid_input(format!("invalid sessionId: {error}")))?;
    if shared.session(raw_id).is_some() {
        return Err(RpcError::invalid_input("session is already active"));
    }
    let bypass_ack = bypass_acknowledged(&params)?;
    let cwd = required_cwd(&params)?;
    let (config, trusted) = shared.loader.load(&cwd).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    let mut settings = shared.loader.settings(&config, &cwd, trusted);
    settings.bypass_acknowledged |= bypass_ack;
    apply_mcp_servers(&mut settings, params.get("mcpServers"), "ACP")
        .map_err(RpcError::invalid_input)?;
    let root = shared.loader.session_root(&config, &cwd);
    let session_workspace = aox_api::session_workspace(&root, id)
        .map_err(|error| RpcError::notice_invalid(&error.notice()))?;
    if !aox_api::trust::same_workspace(&session_workspace, &cwd) {
        return Err(RpcError::notice_invalid(&Notice::new(
            ErrorCode::InvalidInput,
            "session belongs to a different workspace",
        )));
    }
    let cwd_text = cwd.to_string_lossy().to_string();
    let core = tokio::task::spawn_blocking(move || {
        CoreHandle::open_local(&root, Some(id), cwd_text, &settings)
    })
    .await
    .map_err(|error| RpcError::internal_error(error.to_string()))?
    .map_err(|error| RpcError::core_failure(&error))?;
    // Subscribe before the durable grant so its events reach the pump, and
    // close the session if the grant fails so no half-configured session
    // remains reachable.
    let session = Session::start(shared.clone(), core.clone());
    if let Err(error) = apply_additional_directories(&core, &additional) {
        session.close().await;
        return Err(error);
    }
    let id = session.id.clone();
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
    let modes = modes_response(&session.core);
    let config_options = config_options(&session.core);
    let core_for_replay = replay_history.then(|| session.core.clone());
    shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.clone(), session);
    if let Some(core) = core_for_replay {
        for message in core.initial_messages().iter() {
            for update in message_updates(message, None) {
                shared
                    .notify("session/update", json!({"sessionId": id, "update": update}))
                    .await;
            }
        }
        for card in core.initial_tool_cards().iter() {
            let start = json!({
                "sessionUpdate": "tool_call",
                "toolCallId": card.call_id.to_string(),
                "title": card.name,
                "kind": tool_kind(&card.name),
                "status": tool_status(card.status),
                "rawInput": card.input,
            });
            shared
                .notify("session/update", json!({"sessionId": id, "update": start}))
                .await;
            if card.status != ToolCardStatus::Running {
                let mut finish = json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": card.call_id.to_string(),
                    "status": tool_status(card.status),
                });
                if let Some(content) = tool_content(card) {
                    finish["content"] = content;
                }
                shared
                    .notify("session/update", json!({"sessionId": id, "update": finish}))
                    .await;
            }
        }
    }
    let mut response = json!({
        "sessionId": id,
        "modes": modes,
        "configOptions": config_options
    });
    if let Some(message) = continuation {
        response["continuation"] = json!(message.to_string());
    }
    Ok(response)
}

async fn session_list(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let explicit_cwd = match params.get("cwd").and_then(Value::as_str) {
        Some(cwd) => Some(canonical_cwd(cwd)?),
        None => None,
    };
    let cwd = explicit_cwd
        .clone()
        .unwrap_or_else(|| shared.loader.process_cwd.clone());
    let limit = match params.get("limit") {
        None | Some(Value::Null) => SESSION_LIST_PAGE_SIZE,
        Some(value) => value
            .as_u64()
            .filter(|limit| (1..=MAX_SESSION_LIST_LIMIT as u64).contains(limit))
            .map(|limit| limit as usize)
            .ok_or_else(|| RpcError::invalid_input("limit must be an integer between 1 and 100"))?,
    };
    let cursor = match params.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(decode_session_list_cursor(value)?),
        Some(_) => return Err(RpcError::invalid_input("cursor must be a string")),
    };
    let (config, _) = shared.loader.load(&cwd).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    let root = shared.loader.session_root(&config, &cwd);
    let mut sessions = list_sessions(&root)
        .map_err(|error| RpcError::notice_internal(&error.notice()))?
        .into_iter()
        .filter(|summary| {
            summary.origin != SessionOrigin::Subagent
                && summary.delegation_depth == 0
                && explicit_cwd.as_ref().is_none_or(|filter_cwd| {
                    aox_api::trust::same_workspace(std::path::Path::new(&summary.cwd), filter_cwd)
                })
        })
        .collect::<Vec<_>>();
    sessions.sort_by(|left, right| {
        right
            .created_at
            .cmp(&left.created_at)
            .then_with(|| left.id.to_string().cmp(&right.id.to_string()))
    });
    let remaining = sessions
        .into_iter()
        .filter(|summary| {
            cursor.as_ref().is_none_or(|cursor| {
                let id = summary.id.to_string();
                summary.created_at < cursor.created_at
                    || (summary.created_at == cursor.created_at && id > cursor.id)
            })
        })
        .collect::<Vec<_>>();
    let page = remaining.iter().take(limit).collect::<Vec<_>>();
    let next_cursor = (remaining.len() > page.len()).then(|| {
        let last = page.last().expect("a non-empty page");
        encode_session_list_cursor(&SessionListCursor {
            created_at: last.created_at,
            id: last.id.to_string(),
        })
    });
    let sessions = page
        .iter()
        .map(|summary| {
            json!({
                "sessionId": summary.id.to_string(),
                "cwd": summary.cwd,
                "title": summary.title,
                "updatedAt": summary.updated_at,
                "createdAt": summary.created_at,
            })
        })
        .collect::<Vec<_>>();
    let mut response = json!({"sessions": sessions});
    if let Some(cursor) = next_cursor {
        response["nextCursor"] = json!(cursor);
    }
    Ok(response)
}

const SESSION_LIST_PAGE_SIZE: usize = 100;
const MAX_SESSION_LIST_LIMIT: usize = 100;

#[derive(Clone, Debug)]
struct SessionListCursor {
    created_at: i64,
    id: String,
}

fn decode_session_list_cursor(value: &str) -> Result<SessionListCursor, RpcError> {
    use base64::Engine as _;
    if value.is_empty()
        || !value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(RpcError::invalid_input("session/list cursor is invalid"));
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| RpcError::invalid_input("session/list cursor is invalid"))?;
    let parsed: Value = serde_json::from_slice(&bytes)
        .map_err(|_| RpcError::invalid_input("session/list cursor is invalid"))?;
    let array = parsed
        .as_array()
        .filter(|array| array.len() == 2)
        .ok_or_else(|| RpcError::invalid_input("session/list cursor is invalid"))?;
    let created_at = array[0]
        .as_i64()
        .filter(|created_at| *created_at >= 0)
        .ok_or_else(|| RpcError::invalid_input("session/list cursor is invalid"))?;
    let id = array[1]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| RpcError::invalid_input("session/list cursor is invalid"))?;
    let cursor = SessionListCursor {
        created_at,
        id: id.to_string(),
    };
    if encode_session_list_cursor(&cursor) != value {
        return Err(RpcError::invalid_input("session/list cursor is invalid"));
    }
    Ok(cursor)
}

fn encode_session_list_cursor(cursor: &SessionListCursor) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!([cursor.created_at, cursor.id]))
            .unwrap_or_else(|_| b"[]".to_vec()),
    )
}

async fn session_close(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("sessionId is required"))?;
    let session = shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(id)
        .ok_or_else(|| RpcError::invalid_input("unknown session"))?;
    session.close().await;
    Ok(json!({}))
}

async fn session_prompt(
    shared: &Arc<Shared>,
    params: Value,
    cancel: CancellationToken,
) -> Result<Value, RpcError> {
    let id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("sessionId is required"))?;
    let session = shared
        .session(id)
        .ok_or_else(|| RpcError::invalid_input("unknown session"))?;
    let store = session.core.attachments();
    let workspace = session.core.working_directory();
    let content = prompt_blocks(
        params.get("prompt"),
        Some(store.as_ref()),
        Some(std::path::Path::new(&workspace)),
    )?;
    let message = Message::new(MessageRole::User, MessageSource::User, content);
    let reason = session.prompt(message, cancel).await?;
    Ok(json!({"stopReason": reason}))
}

fn prompt_blocks(
    prompt: Option<&Value>,
    store: Option<&aox_attachment::AttachmentStore>,
    workspace: Option<&std::path::Path>,
) -> Result<Vec<ContentBlock>, RpcError> {
    let Some(prompt) = prompt.and_then(Value::as_array) else {
        return Err(RpcError::invalid_input("prompt must be an array"));
    };
    let mut content = Vec::with_capacity(prompt.len());
    let mut visible = false;
    let mut attachments = 0usize;
    for block in prompt {
        let Some(kind) = block.get("type").and_then(Value::as_str) else {
            return Err(RpcError::invalid_input("prompt block is missing type"));
        };
        match kind {
            "text" => {
                let value = block
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_input("text block is missing text"))?;
                visible |= !value.trim().is_empty();
                content.push(ContentBlock::text(value));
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
            "resource_link" => {
                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                let uri = block.get("uri").and_then(Value::as_str).unwrap_or("");
                if let Some(path) = file_uri_path(uri) {
                    attachments += 1;
                    if let Some(store) = store {
                        let workspace = workspace.ok_or_else(|| {
                            RpcError::invalid_input("resource_link file is outside the workspace")
                        })?;
                        let canonical_candidate = resolve_workspace_path(
                            workspace,
                            path.as_str(),
                            "resource_link file is outside the workspace",
                        )?;
                        match std::fs::read(&canonical_candidate) {
                            Ok(bytes) => {
                                let name = if name.is_empty() {
                                    canonical_candidate.file_name().map_or_else(
                                        || path.clone(),
                                        |value| value.to_string_lossy().to_string(),
                                    )
                                } else {
                                    name.to_string()
                                };
                                let attachment = store
                                    .save_file(&bytes, &name)
                                    .map_err(|error| RpcError::invalid_input(error.to_string()))?;
                                content.push(ContentBlock::FileRef { attachment });
                            }
                            Err(error) => content.push(ContentBlock::text(format!(
                                "[resource_link {name}: cannot read {path}: {error}]"
                            ))),
                        }
                    } else {
                        content.push(ContentBlock::File {
                            path,
                            media_type: None,
                        });
                    }
                } else {
                    content.push(ContentBlock::text(format!(
                        "[resource_link name={name} uri={uri}]"
                    )));
                }
            }
            "resource" => {
                let resource = block
                    .get("resource")
                    .and_then(Value::as_object)
                    .ok_or_else(|| RpcError::invalid_input("resource block is missing resource"))?;
                let uri = resource.get("uri").and_then(Value::as_str).unwrap_or("");
                if let Some(text) = resource.get("text").and_then(Value::as_str) {
                    visible |= !text.trim().is_empty();
                    let formatted = if uri.is_empty() {
                        text.to_string()
                    } else {
                        format!("[resource {uri}]\n{text}")
                    };
                    content.push(ContentBlock::text(formatted));
                } else if let Some(data) = resource
                    .get("blob")
                    .and_then(Value::as_str)
                    .filter(|blob| !blob.is_empty())
                {
                    if data.len() > MAX_IMAGE_BASE64_BYTES {
                        return Err(RpcError::invalid_input(
                            "resource blob exceeds the 5 MiB attachment limit",
                        ));
                    }
                    let mime = resource.get("mimeType").and_then(Value::as_str);
                    if let Some(media_type) = mime.filter(|m| supported_image_mime(m)) {
                        attachments += 1;
                        if let Some(store) = store {
                            use base64::Engine as _;
                            let bytes = base64::engine::general_purpose::STANDARD
                                .decode(data)
                                .map_err(|_| {
                                    RpcError::invalid_input("resource blob is not valid base64")
                                })?;
                            let name = (!uri.is_empty()).then_some(uri);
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
                    } else {
                        use base64::Engine as _;
                        let decoded_len = base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .map(|b| b.len())
                            .map_err(|_| {
                                RpcError::invalid_input("resource blob is not valid base64")
                            })?;
                        visible = true;
                        content.push(ContentBlock::text(format!(
                            "[resource {uri}: {decoded_len} bytes]"
                        )));
                    }
                } else {
                    return Err(RpcError::invalid_input(
                        "resource block must contain text or blob",
                    ));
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
            "prompt may contain at most {MAX_MEDIA_PER_REQUEST} attachments"
        )));
    }
    if !visible {
        return Err(RpcError::invalid_input(
            "prompt requires non-empty text alongside any attachments",
        ));
    }
    Ok(content)
}

fn file_uri_path(uri: &str) -> Option<String> {
    let path = uri.strip_prefix("file://")?;
    let path = if path.len() >= 3 && path.as_bytes()[0] == b'/' && path.as_bytes()[2] == b':' {
        &path[1..]
    } else {
        path
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    percent_decode(path)
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            output.push(u8::from_str_radix(text, 16).ok()?);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).ok()
}

fn required_cwd(params: &Value) -> Result<PathBuf, RpcError> {
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_input("cwd is required"))?;
    canonical_cwd(cwd)
}

fn canonical_cwd(cwd: &str) -> Result<PathBuf, RpcError> {
    let path = PathBuf::from(cwd);
    if !path.is_absolute() {
        return Err(RpcError::invalid_input("cwd must be absolute"));
    }
    path.canonicalize()
        .map_err(|error| RpcError::invalid_input(format!("cwd cannot be resolved: {error}")))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_blocks_accept_text_images_and_file_links() {
        let blocks = prompt_blocks(
            Some(&json!([
                {"type": "text", "text": "look"},
                {"type": "image", "data": "AA==", "mimeType": "image/png"},
                {"type": "resource_link", "name": "main", "uri": "file:///C:/work/src/main.rs"}
            ])),
            None,
            None,
        )
        .unwrap();
        assert_eq!(blocks.len(), 3);
        assert!(matches!(blocks[1], ContentBlock::Image { .. }));
        match &blocks[2] {
            ContentBlock::File { path, .. } => assert_eq!(path, "C:/work/src/main.rs"),
            other => panic!("expected a file block, got {other:?}"),
        }
        let remote = prompt_blocks(
            Some(&json!([
                {"type": "text", "text": "look"},
                {"type": "resource_link", "name": "docs", "uri": "https://example.com/x"}
            ])),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            remote[1].as_text().unwrap(),
            "[resource_link name=docs uri=https://example.com/x]"
        );
        assert!(prompt_blocks(
            Some(&json!([
                {"type": "image", "data": "AA==", "mimeType": "image/png"}
            ])),
            None,
            None,
        )
        .is_err());
        assert!(prompt_blocks(
            Some(&json!([
                {"type": "text", "text": "x"},
                {"type": "image", "data": "AA==", "mimeType": "image/bmp"}
            ])),
            None,
            None,
        )
        .is_err());
        assert_eq!(
            file_uri_path("file:///C:/a%20b.txt").as_deref(),
            Some("C:/a b.txt")
        );
    }

    #[test]
    fn prompt_blocks_store_attachments_when_a_store_is_attached() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = aox_attachment::AttachmentStore::new(temp.path().join("attachments"));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([1, 2, 3, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
        let blocks = prompt_blocks(
            Some(&json!([
                {"type": "text", "text": "look"},
                {"type": "image", "data": encoded, "mimeType": "image/png"}
            ])),
            Some(&store),
            Some(temp.path()),
        )
        .unwrap();
        match &blocks[1] {
            ContentBlock::ImageRef { attachment } => {
                assert!(!store.read_image(attachment).unwrap().is_empty());
            }
            other => panic!("expected an image reference, got {other:?}"),
        }
        assert!(file_uri_path("https://example.com/x").is_none());
    }

    #[test]
    fn stop_reasons_map_to_acp_values() {
        assert_eq!(stop_reason(Some(&TurnEndReason::Completed)), "end_turn");
        assert_eq!(stop_reason(Some(&TurnEndReason::MaxTokens)), "max_tokens");
        assert_eq!(
            stop_reason(Some(&TurnEndReason::MaxSteps)),
            "max_turn_requests"
        );
        assert_eq!(
            stop_reason(Some(&TurnEndReason::MaxTurns)),
            "max_turn_requests"
        );
        assert_eq!(stop_reason(Some(&TurnEndReason::Interrupted)), "cancelled");
        assert_eq!(
            stop_reason(Some(&TurnEndReason::Error {
                code: ErrorCode::ToolError.as_str().to_string(),
                message: "bad".to_string()
            })),
            "refusal"
        );
    }

    #[tokio::test]
    async fn a_user_question_request_round_trips_answers() {
        let (writer, mut receiver) = mpsc::channel(8);
        let shared = Arc::new(Shared {
            writer,
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            inflight_requests: InflightRequests::new(),
            next_request: AtomicU64::new(1),
            loader: Arc::new(Loader {
                config_path: None,
                trust_store: None,
                process_cwd: std::env::current_dir().unwrap(),
                trust_project: false,
            }),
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
            async move { request_user_question(shared, core, "session-1".to_string(), question).await }
        });
        let request = receiver.recv().await.unwrap();
        assert_eq!(request["method"], "session/request_user_question");
        assert_eq!(request["params"]["toolCallId"], "call-q");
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
        let answered = json!({"answers": [{"id": "q1", "selected": ["B"]}]});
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
    async fn a_permission_request_round_trips_a_nested_response() {
        let (writer, mut receiver) = mpsc::channel(8);
        let shared = Arc::new(Shared {
            writer,
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            inflight_requests: InflightRequests::new(),
            next_request: AtomicU64::new(1),
            loader: Arc::new(Loader {
                config_path: None,
                trust_store: None,
                process_cwd: std::env::current_dir().unwrap(),
                trust_project: false,
            }),
            closed: CancellationToken::new(),
        });
        let ask = tokio::spawn({
            let shared = shared.clone();
            async move { ask_client_permission(&shared, json!({"sessionId": "s"})).await }
        });
        let request = receiver.recv().await.unwrap();
        assert_eq!(request["method"], "session/request_permission");
        let id = request["id"].as_u64().unwrap();
        let sender = shared
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id)
            .expect("pending permission request");
        sender
            .send(Ok(
                json!({"outcome":{"outcome":"selected","optionId":"allow_once"}}),
            ))
            .unwrap();
        assert_eq!(ask.await.unwrap(), ApprovalOutcome::AllowedOnce);
    }

    #[test]
    fn plugin_and_injected_user_messages_become_updates() {
        let plugin = Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: "aox.subagent".to_string(),
            },
            vec![ContentBlock::text("subagent finished")],
        );
        let updates = message_updates(&plugin, None);
        assert_eq!(updates[0]["sessionUpdate"], "agent_message_chunk");

        let context = Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: "aox.context.instructions".to_string(),
            },
            vec![ContentBlock::text("private project instruction")],
        );
        assert!(message_updates(&context, None).is_empty());

        let injected = Message::user("steering note");
        let updates = message_updates(&injected, None);
        assert_eq!(updates[0]["sessionUpdate"], "user_message_chunk");
        assert!(message_updates(&injected, Some(injected.id)).is_empty());
        assert!(message_updates(&Message::user("tool result"), None)
            .iter()
            .all(|update| update["sessionUpdate"] == "user_message_chunk"));
    }

    #[test]
    fn prompt_blocks_resolve_relative_resource_links_against_workspace() {
        let workspace = tempfile::TempDir::new().unwrap();
        let store = aox_attachment::AttachmentStore::new(workspace.path().join("attachments"));
        std::fs::create_dir_all(workspace.path().join("notes")).unwrap();
        std::fs::write(workspace.path().join("notes/info.txt"), "workspace-link").unwrap();

        let blocks = prompt_blocks(
            Some(&json!([
                {"type": "text", "text": "look"},
                {"type": "resource_link", "name": "info", "uri": "file://notes/info.txt"}
            ])),
            Some(&store),
            Some(workspace.path()),
        )
        .unwrap();
        match &blocks[1] {
            ContentBlock::FileRef { attachment } => {
                assert_eq!(store.read_file(attachment).unwrap(), b"workspace-link");
            }
            other => panic!("expected FileRef, got {other:?}"),
        }

        assert!(prompt_blocks(
            Some(&json!([
                {"type": "text", "text": "look"},
                {"type": "resource_link", "name": "bad", "uri": "file://../secret.txt"}
            ])),
            Some(&store),
            Some(workspace.path()),
        )
        .is_err());
    }

    #[test]
    fn assistant_updates_do_not_duplicate_already_streamed_chunks() {
        let mut streamed_text = "Hello world".to_string();
        let mut streamed_reasoning = "Thinking".to_string();
        let message = Message::new(
            MessageRole::Assistant,
            MessageSource::Model {
                provider: "mock".to_string(),
                model: "mock-1".to_string(),
            },
            vec![
                ContentBlock::Reasoning {
                    text: "Thinking".to_string(),
                    signature: None,
                },
                ContentBlock::text("Hello world"),
            ],
        );
        let updates =
            assistant_updates_with_stream(&message, &mut streamed_text, &mut streamed_reasoning);
        assert!(updates.is_empty());
        assert!(streamed_text.is_empty());
        assert!(streamed_reasoning.is_empty());

        let updates =
            assistant_updates_with_stream(&message, &mut streamed_text, &mut streamed_reasoning);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0]["sessionUpdate"], "agent_thought_chunk");
        assert_eq!(updates[1]["sessionUpdate"], "agent_message_chunk");
    }

    #[test]
    fn permission_options_map_to_core_outcomes() {
        assert_eq!(
            permission_outcome(&json!({"outcome":{"outcome":"selected","optionId":"allow_once"}})),
            ApprovalOutcome::AllowedOnce
        );
        assert_eq!(
            permission_outcome(
                &json!({"outcome":{"outcome":"selected","optionId":"allow_always"}})
            ),
            ApprovalOutcome::AllowedAlways
        );
        assert_eq!(
            permission_outcome(&json!({"outcome":{"outcome":"selected","optionId":"reject_once"}})),
            ApprovalOutcome::Rejected
        );
        assert_eq!(
            permission_outcome(&json!({"outcome":{"outcome":"cancelled"}})),
            ApprovalOutcome::Cancelled
        );
        assert_eq!(
            permission_outcome(&json!({"outcome":"selected","optionId":"allow_once"})),
            ApprovalOutcome::Unavailable
        );
        assert_eq!(
            permission_outcome(&json!({"outcome":{"outcome":"selected","optionId":"unknown"}})),
            ApprovalOutcome::Rejected
        );
        assert_eq!(
            permission_outcome(&json!({"outcome":{"outcome":"unknown"}})),
            ApprovalOutcome::Unavailable
        );
    }
}
