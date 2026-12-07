//! The controller owns the core handle and its event receiver. Renderers read
//! snapshots and dispatch intents; they never subscribe to core events or call
//! core mutation methods themselves.

use std::collections::BTreeMap;

use aox_api::{
    AgentStatus, CoreEvent, CoreHandle, CoreSnapshot, Notice, ProviderCatalogView, SelectionSource,
    SelectionView,
};
use aox_types::{AbortReason, Message, MessageId};
use tokio::sync::broadcast;

use crate::composer::{ComposerState, SubmitPriority};
use crate::intent::{UiError, UiIntent, UiOutcome};
use crate::list::{ListId, ListModel};
use crate::overlay::OverlayStack;
use crate::picker::{PickerId, PickerModel};
use crate::preferences::UiPreferences;
use crate::snapshot::UiSnapshot;
use crate::view::ViewAction;

/// Events drained from the controller's single subscription.
#[derive(Default)]
pub struct EventPoll {
    pub events: Vec<CoreEvent>,
    pub lagged: Option<u64>,
    pub closed: bool,
}

pub struct UiController {
    core: Option<CoreHandle>,
    events: Option<broadcast::Receiver<CoreEvent>>,
    source: SelectionSource,
    overlays: OverlayStack,
    lists: BTreeMap<ListId, ListModel>,
    pickers: BTreeMap<PickerId, PickerModel>,
    composer: ComposerState,
    preferences: UiPreferences,
    notices: Vec<Notice>,
}

impl UiController {
    /// Detached controllers serve pre-core surfaces such as the launch picker.
    #[must_use]
    pub fn detached(source: SelectionSource) -> Self {
        Self {
            core: None,
            events: None,
            source,
            overlays: OverlayStack::new(),
            lists: BTreeMap::new(),
            pickers: BTreeMap::new(),
            composer: ComposerState::default(),
            preferences: UiPreferences::default(),
            notices: Vec::new(),
        }
    }

    /// Attaches a core. The initial snapshot is captured before subscribing,
    /// because subscribing releases the core's start gate and may begin
    /// recovered work.
    #[must_use]
    pub fn attach(core: CoreHandle, source: SelectionSource) -> (Self, UiSnapshot) {
        let initial = ui_snapshot(&core.snapshot(), Vec::new());
        let events = core.subscribe();
        (
            Self {
                core: Some(core),
                events: Some(events),
                source,
                overlays: OverlayStack::new(),
                lists: BTreeMap::new(),
                pickers: BTreeMap::new(),
                composer: ComposerState::default(),
                preferences: UiPreferences::default(),
                notices: Vec::new(),
            },
            initial,
        )
    }

    #[must_use]
    pub fn is_attached(&self) -> bool {
        self.core.is_some()
    }

    #[must_use]
    pub fn session_id(&self) -> Option<aox_types::SessionId> {
        self.core.as_ref().map(CoreHandle::session_id)
    }

    /// Transitional access for surfaces not yet expressed as intents. New
    /// surfaces must dispatch; this accessor is removed once migration ends.
    #[must_use]
    pub fn core(&self) -> Option<&CoreHandle> {
        self.core.as_ref()
    }

    #[must_use]
    pub fn preference(&self) -> &UiPreferences {
        &self.preferences
    }

    pub fn preferences_mut(&mut self) -> &mut UiPreferences {
        &mut self.preferences
    }

    #[must_use]
    pub fn overlays(&self) -> &OverlayStack {
        &self.overlays
    }

    #[must_use]
    pub fn composer(&self) -> &ComposerState {
        &self.composer
    }

    #[must_use]
    pub fn list(&self, id: &ListId) -> Option<&ListModel> {
        self.lists.get(id)
    }

    #[must_use]
    pub fn picker(&self, id: &PickerId) -> Option<&PickerModel> {
        self.pickers.get(id)
    }

    #[must_use]
    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    /// Runtime-adjustable core options, when a core is attached.
    #[must_use]
    pub fn settings_view(&self) -> Option<aox_api::SettingsView> {
        self.core.as_ref().map(CoreHandle::settings_view)
    }

    /// Updates one core option through the controller.
    pub fn update_setting(
        &self,
        key: &str,
        value: aox_api::SettingValue,
    ) -> Result<aox_api::SettingsView, aox_api::SettingsError> {
        self.update_setting_with_bypass_ack(key, value, false)
    }

    /// Updates one core option with explicit bypass-permission acknowledgement.
    pub fn update_setting_with_bypass_ack(
        &self,
        key: &str,
        value: aox_api::SettingValue,
        bypass_acknowledged: bool,
    ) -> Result<aox_api::SettingsView, aox_api::SettingsError> {
        self.core.as_ref().map_or_else(
            || Err(aox_api::SettingsError::Closed),
            |core| core.update_setting_with_bypass_ack(key, value, bypass_acknowledged),
        )
    }

    /// Cheap catalog and selection reads for surfaces that only need those
    /// fields; `snapshot()` captures the whole session.
    #[must_use]
    pub fn catalog(&self) -> Option<ProviderCatalogView> {
        self.core.as_ref().and_then(CoreHandle::provider_catalog)
    }

    #[must_use]
    pub fn selection(&self) -> SelectionView {
        self.core
            .as_ref()
            .map_or_else(SelectionView::default, CoreHandle::selection_view)
    }

    #[must_use]
    pub fn snapshot(&self) -> UiSnapshot {
        self.core.as_ref().map_or_else(UiSnapshot::default, |core| {
            ui_snapshot(&core.snapshot(), self.notices.clone())
        })
    }

    /// Drains the controller's subscription without blocking. `Lagged` keeps
    /// the newest retained events and reports the drop count.
    pub fn poll_events(&mut self) -> EventPoll {
        let mut poll = EventPoll::default();
        let Some(events) = &mut self.events else {
            return poll;
        };
        loop {
            match events.try_recv() {
                Ok(event) => poll.events.push(event),
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Lagged(dropped)) => {
                    poll.lagged = Some(poll.lagged.map_or(dropped, |current| current.max(dropped)));
                }
                Err(broadcast::error::TryRecvError::Closed) => {
                    poll.closed = true;
                    break;
                }
            }
        }
        poll
    }

    /// Events are hints; `snapshot()` reads the live core. Only presentation
    /// notices accumulate here.
    pub fn observe(&mut self, event: &CoreEvent) {
        if let CoreEvent::Error(notice) = event {
            self.notices.push(notice.clone());
            if self.notices.len() > 50 {
                self.notices.remove(0);
            }
        }
    }

    /// Reloads managed policy rules. The only current caller needs `&mut`
    /// access to the handle; the controller owns it so renderers do not.
    pub fn reload_policy(&mut self) -> Result<(), aox_api::CoreError> {
        let Some(core) = &mut self.core else {
            return Err(aox_api::CoreError::Closed);
        };
        core.reload_managed_policy()
    }

    /// Stops the core thread. Idempotent for already-dropped handles.
    pub fn shutdown(&mut self) {
        self.events.take();
        if let Some(core) = self.core.take() {
            let _ = core.shutdown();
        }
    }

    pub fn apply_view(&mut self, action: ViewAction) {
        match action {
            ViewAction::OpenOverlay { id, kind } => {
                self.overlays.open(id, kind);
            }
            ViewAction::CloseOverlay(id) => {
                self.overlays.close(&id);
            }
            ViewAction::CloseTopOverlay => {
                self.overlays.close_top();
            }
            ViewAction::SyncList { list, len } => {
                self.lists.entry(list).or_default().set_len(len);
            }
            ViewAction::MoveSelection { list, delta } => {
                if let Some(model) = self.lists.get_mut(&list) {
                    model.move_by(delta);
                }
            }
            ViewAction::MoveSelectionWrapping { list, delta } => {
                if let Some(model) = self.lists.get_mut(&list) {
                    model.move_by_wrapping(delta);
                }
            }
            ViewAction::PageSelection { list, delta, page } => {
                if let Some(model) = self.lists.get_mut(&list) {
                    model.page(delta, page);
                }
            }
            ViewAction::Select { list, index } => {
                if let Some(model) = self.lists.get_mut(&list) {
                    model.select(index);
                }
            }
            ViewAction::SelectFirst { list } => {
                if let Some(model) = self.lists.get_mut(&list) {
                    model.home();
                }
            }
            ViewAction::SelectLast { list } => {
                if let Some(model) = self.lists.get_mut(&list) {
                    model.end();
                }
            }
            ViewAction::SyncPicker {
                picker,
                total,
                visible,
            } => {
                self.pickers
                    .entry(picker)
                    .or_insert_with(|| PickerModel::new(total))
                    .reset(total, visible);
            }
            ViewAction::SetPickerQuery { picker, query } => {
                if let Some(model) = self.pickers.get_mut(&picker) {
                    model.set_query(query);
                }
            }
            ViewAction::MovePicker { picker, delta } => {
                if let Some(model) = self.pickers.get_mut(&picker) {
                    model.move_by(delta);
                }
            }
            ViewAction::SelectPicker { picker, index } => {
                if let Some(model) = self.pickers.get_mut(&picker) {
                    model.select_visible(index);
                }
            }
            ViewAction::SetComposerText(text) => self.composer.set_text(text),
            ViewAction::SetPriority(priority) => self.composer.set_priority(priority),
        }
    }

    pub fn dispatch(&mut self, intent: UiIntent) -> Result<UiOutcome, UiError> {
        let Some(core) = &self.core else {
            return Err(UiError::NoCore);
        };
        let status = core.status();
        let source = self.source;
        let mut outcome = UiOutcome::default();
        match intent {
            UiIntent::Submit { message, priority } => {
                outcome.message_id = Some(submit(core, status, message, priority)?);
            }
            UiIntent::SubmitComposer => {
                let priority = self.composer.priority();
                let Some(text) = self.composer.take_text() else {
                    return Ok(outcome);
                };
                outcome.message_id = Some(submit(core, status, Message::user(text), priority)?);
            }
            UiIntent::CancelTurn => {
                core.cancel(AbortReason::UserCancel, false)?;
            }
            UiIntent::Approve {
                id,
                outcome: approval,
            } => {
                core.respond_permission(id, approval)?;
            }
            UiIntent::AnswerQuestion {
                call,
                outcome: answer,
            } => {
                core.respond_question(call, answer)?;
            }
            UiIntent::SetPermissionMode { mode, acknowledged } => {
                core.try_set_permission_mode_acknowledged(mode, acknowledged)?;
            }
            UiIntent::SelectModel { selection, scope } => match scope {
                aox_api::SelectionScope::Session => {
                    outcome.selection = Some(core.select_model(selection, source)?);
                }
                aox_api::SelectionScope::Default => {
                    core.set_default_selection(selection)?;
                    outcome.selection = Some(core.selection_view());
                }
            },
            UiIntent::SetCredential { provider, secret } => {
                core.set_provider_credential(&provider, secret.expose())?;
                outcome.selection = Some(core.selection_view());
            }
            UiIntent::ClearCredential { provider } => {
                core.clear_provider_credential(&provider)?;
                outcome.selection = Some(core.selection_view());
            }
            UiIntent::TestProvider { provider } => {
                outcome.provider_test = Some(core.test_provider(&provider)?);
            }
            UiIntent::ReloadCatalog => {
                core.reload_catalog()?;
            }
            UiIntent::Compact => {
                core.compact()?;
            }
        }
        Ok(outcome)
    }
}

fn submit(
    core: &CoreHandle,
    status: AgentStatus,
    message: Message,
    priority: SubmitPriority,
) -> Result<MessageId, UiError> {
    // Priority only selects submit versus steer; the renderer owns any
    // deferred queue that must survive status changes.
    if status == AgentStatus::Running && priority == SubmitPriority::Now {
        Ok(core.steer_message(message)?)
    } else {
        Ok(core.submit_message(message)?)
    }
}

fn ui_snapshot(snapshot: &CoreSnapshot, notices: Vec<Notice>) -> UiSnapshot {
    UiSnapshot {
        as_of_seq: snapshot.as_of_seq,
        session_id: Some(snapshot.conversation.session_id),
        conversation: Some(snapshot.conversation.clone()),
        projections: snapshot.projections.clone(),
        diagnostics: snapshot.diagnostics.clone(),
        status: snapshot.status,
        metrics: snapshot.metrics.clone(),
        queue: Some(snapshot.queue.clone()),
        goal: snapshot.goal.clone(),
        recovery: snapshot.recovery.clone(),
        catalog: snapshot.catalog.clone(),
        selection: snapshot.selection.clone(),
        notices,
    }
}
