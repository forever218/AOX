use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aox_api::{
    list_sessions, AbortReason, AgentStatus, ApprovalId, ApprovalOutcome, ConversationView,
    CoreEvent, CoreHandle, ErrorCode, Message, MessageRole, MessageSource, ModelSelection, Notice,
    SelectionSource, SessionId, SessionOrigin, ToolCallId, ToolCardStatus, ToolCardView,
    TurnEndReason,
};
use aox_types::{
    supported_image_mime, ContentBlock, MessageId, MAX_IMAGE_BASE64_BYTES, MAX_MEDIA_PER_REQUEST,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use aox_adapter::{
    apply_mcp_servers, notification, parse_line, request, result, Incoming, Loader, RpcError,
    METHOD_NOT_FOUND,
};

const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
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
                let shared = shared.clone();
                tokio::spawn(async move {
                    let response = handle_request(&shared, &method, params).await;
                    let value = match response {
                        Ok(value) => result(&id, value),
                        Err(rpc_error) => aox_adapter::error(&id, &rpc_error),
                    };
                    let _ = shared.send(value).await;
                });
            }
            Incoming::Notification { method, params } => {
                if method == "session/cancel" || method == "$/cancel_request" {
                    let shared = shared.clone();
                    tokio::spawn(async move {
                        handle_cancel(&shared, &params).await;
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
                }
            }
        }
    }

    shared.closed.cancel();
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

    async fn prompt(&self, message: Message) -> Result<&'static str, RpcError> {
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
        let outcome = tokio::time::timeout(PROMPT_TIMEOUT, self.wait_turn(before)).await;
        self.finish_prompt(message_id);
        match outcome {
            Ok(Some((reason, error))) => match error {
                Some(error) => Err(RpcError::notice_internal(&error)),
                None => Ok(stop_reason(reason.as_ref())),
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
    loop {
        tokio::select! {
            _ = closed.cancelled() => break,
            event = events.recv() => match event {
                Ok(CoreEvent::Conversation(view)) => {
                    let prompt_message = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .prompt_message;
                    emit_messages(
                        &shared,
                        &session_id,
                        &view,
                        &mut sent_messages,
                        prompt_message,
                    )
                    .await;
                    emit_tools(&shared, &session_id, &view, &mut sent_tools).await;
                    if let Some(approval) = &view.pending_approval {
                        if requested_approvals.insert(approval.id) {
                            let shared = shared.clone();
                            let core = core.clone();
                            let approval = approval.clone();
                            let session_id = session_id.clone();
                            tokio::spawn(async move {
                                request_permission(shared, core, session_id, approval).await;
                            });
                        }
                    }
                    let pending_question = view
                        .pending_question
                        .as_ref()
                        .map(|question| question.call_id.clone());
                    if pending_question != requested_question {
                        requested_question = pending_question;
                        if let Some(question) = &view.pending_question {
                            let shared = shared.clone();
                            let core = core.clone();
                            let question = question.clone();
                            let session_id = session_id.clone();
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
                            // The prompt's message is in this turn; its end is
                            // the one this prompt owns.
                            state.prompt_admitted = Some(state.generation);
                        }
                    }
                    if view.status == AgentStatus::Idle
                        && state.prompt_pending
                        && state.prompt_admitted.is_some()
                    {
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
                        // If the prompt's message is neither in the transcript
                        // nor still queued, it was claimed and lost before
                        // admission. Resolve the request instead of waiting for
                        // the prompt timeout.
                        if let Some(message_id) = state.prompt_message {
                            let still_queued = core
                                .queue()
                                .map(|queue| {
                                    queue.next_turn.iter().any(|entry| entry.id == message_id)
                                })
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
                Ok(CoreEvent::Status(AgentStatus::Disposed)) => {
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
                }
            }
        }
    }
}

async fn emit_messages(
    shared: &Arc<Shared>,
    session_id: &str,
    view: &ConversationView,
    sent: &mut HashSet<MessageId>,
    prompt_message: Option<MessageId>,
) {
    for message in view.messages.iter() {
        if !sent.insert(message.id) {
            continue;
        }
        for update in message_updates(message, prompt_message) {
            shared
                .notify(
                    "session/update",
                    json!({"sessionId": session_id, "update": update}),
                )
                .await;
        }
    }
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
    text.chars().take(limit).collect()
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
        "session/prompt" => session_prompt(shared, params).await,
        "session/cancel" => {
            handle_cancel(shared, &params).await;
            Ok(json!({}))
        }
        "$/cancel_request" => Ok(json!({})),
        "session/set_mode" => set_session_mode(shared, params).await,
        "session/set_config_option" => set_session_config(shared, params).await,
        "session/set_working_directory" => set_working_directory(shared, params).await,
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown ACP method: {method}"),
        )),
    }
}

async fn read_limited(
    reader: &mut BufReader<tokio::io::Stdin>,
    out: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    loop {
        let (take, newline) = {
            let buf = reader.fill_buf().await?;
            if buf.is_empty() {
                return Ok(out.len());
            }
            let newline = buf.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(buf.len(), |index| index + 1);
            if out.len().saturating_add(take) > limit {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "inbound frame exceeds the size limit",
                ));
            }
            out.extend_from_slice(&buf[..take]);
            (take, newline.is_some())
        };
        reader.consume(take);
        if newline {
            return Ok(out.len());
        }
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
    let cwd = required_cwd(&params)?;
    let (config, trusted) = shared.loader.load(&cwd).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    let mut settings = shared.loader.settings(&config, &cwd, trusted);
    apply_mcp_servers(&mut settings, params.get("mcpServers"), "ACP")
        .map_err(RpcError::invalid_input)?;
    let permission_mode = settings.permission_mode;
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
    let config_options = config_options(&core);
    shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.clone(), session);
    Ok(json!({
        "sessionId": id,
        "modes": modes_response(permission_mode),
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
            "currentValue": current_model,
            "options": model_options
        },
        {
            "id": "reasoning_effort",
            "name": "Reasoning effort",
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
            Ok(json!({"configId": "model", "selection": view}))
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
            Ok(json!({"configId": "reasoning_effort", "selection": view}))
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
    session
        .core
        .try_set_permission_mode(mode)
        .map_err(|error| RpcError::core_failure(&error))?;
    Ok(json!({"modeId": mode.as_str()}))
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

fn modes_response(current: aox_types::PermissionMode) -> Value {
    use aox_types::PermissionMode;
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
        "availableModes": modes.iter().map(|mode| json!({
            "id": mode.as_str(),
            "name": mode.as_str()
        })).collect::<Vec<_>>()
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
    session_resume(shared, params).await
}

async fn session_resume(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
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
    let cwd = required_cwd(&params)?;
    let (config, trusted) = shared.loader.load(&cwd).map_err(|error| {
        RpcError::notice_invalid(&Notice::new(ErrorCode::ConfigError, error.to_string()))
    })?;
    let mut settings = shared.loader.settings(&config, &cwd, trusted);
    apply_mcp_servers(&mut settings, params.get("mcpServers"), "ACP")
        .map_err(RpcError::invalid_input)?;
    let permission_mode = settings.permission_mode;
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
    let config_options = config_options(&session.core);
    shared
        .sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.clone(), session);
    let mut response = json!({
        "sessionId": id,
        "modes": modes_response(permission_mode),
        "configOptions": config_options
    });
    if let Some(message) = continuation {
        response["continuation"] = json!(message.to_string());
    }
    Ok(response)
}

async fn session_list(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
    let cwd = match params.get("cwd").and_then(Value::as_str) {
        Some(cwd) => canonical_cwd(cwd)?,
        None => shared.loader.process_cwd.clone(),
    };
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
            summary.origin != SessionOrigin::Subagent && summary.delegation_depth == 0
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

async fn session_prompt(shared: &Arc<Shared>, params: Value) -> Result<Value, RpcError> {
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
    let reason = session.prompt(message).await?;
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
                        let allowed = workspace.is_some_and(|workspace| {
                            let workspace = std::fs::canonicalize(workspace)
                                .unwrap_or_else(|_| workspace.to_path_buf());
                            let candidate = std::path::Path::new(path.as_str());
                            let candidate = if candidate.is_absolute() {
                                candidate.to_path_buf()
                            } else {
                                workspace.join(candidate)
                            };
                            std::fs::canonicalize(candidate.as_path())
                                .unwrap_or(candidate)
                                .starts_with(&workspace)
                        });
                        if !allowed {
                            return Err(RpcError::invalid_input(
                                "resource_link file is outside the workspace",
                            ));
                        }
                        match std::fs::read(path.as_str()) {
                            Ok(bytes) => {
                                let name = if name.is_empty() {
                                    std::path::Path::new(&path).file_name().map_or_else(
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
