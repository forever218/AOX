//! Session set and shared UI state. The TUI still parks `App`s while the
//! remaining surfaces migrate; this host is the target owner for controllers.

use std::collections::BTreeMap;

use aox_api::{AgentStatus, ModelSelectionRecord};
use aox_types::SessionId;

use crate::controller::UiController;
use crate::preferences::UiPreferences;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ComposerDraft {
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Attention {
    pub approval: bool,
    pub question: bool,
    pub error: bool,
    pub completed: bool,
}

impl Attention {
    #[must_use]
    pub fn any(self) -> bool {
        self.approval || self.question || self.error || self.completed
    }
}

#[derive(Clone, Debug)]
pub struct SessionsView {
    pub id: SessionId,
    pub status: AgentStatus,
    pub route: Option<ModelSelectionRecord>,
    pub pending_input: usize,
    pub attention: Attention,
}

#[derive(Default)]
pub struct UiHost {
    pub sessions: BTreeMap<SessionId, UiController>,
    pub active: Option<SessionId>,
    pub drafts: BTreeMap<SessionId, ComposerDraft>,
    pub attention: BTreeMap<SessionId, Attention>,
    pub preferences: UiPreferences,
}

impl UiHost {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a controller. An existing controller for the same session is
    /// returned rather than silently dropped; the caller decides whether to
    /// replace it.
    pub fn insert(&mut self, id: SessionId, controller: UiController) -> Option<UiController> {
        self.sessions.insert(id, controller)
    }

    pub fn remove(&mut self, id: &SessionId) -> Option<UiController> {
        self.drafts.remove(id);
        self.attention.remove(id);
        if self.active == Some(*id) {
            self.active = None;
        }
        self.sessions.remove(id)
    }

    #[must_use]
    pub fn get(&self, id: &SessionId) -> Option<&UiController> {
        self.sessions.get(id)
    }

    pub fn get_mut(&mut self, id: &SessionId) -> Option<&mut UiController> {
        self.sessions.get_mut(id)
    }

    /// Activates a session that is present in the host.
    pub fn set_active(&mut self, id: SessionId) -> bool {
        if !self.sessions.contains_key(&id) {
            return false;
        }
        self.active = Some(id);
        true
    }

    #[must_use]
    pub fn active_controller(&self) -> Option<&UiController> {
        self.active.and_then(|id| self.sessions.get(&id))
    }

    pub fn active_controller_mut(&mut self) -> Option<&mut UiController> {
        let id = self.active?;
        self.sessions.get_mut(&id)
    }

    pub fn save_draft(&mut self, id: SessionId, text: impl Into<String>) {
        self.drafts.insert(id, ComposerDraft { text: text.into() });
    }

    pub fn take_draft(&mut self, id: &SessionId) -> Option<String> {
        self.drafts.remove(id).map(|draft| draft.text)
    }

    pub fn set_attention(&mut self, id: SessionId, attention: Attention) {
        self.attention.insert(id, attention);
    }

    /// Snapshot-derived rows for a session rail. Item payloads stay in the
    /// controllers and core snapshots.
    #[must_use]
    pub fn session_views(&self) -> Vec<SessionsView> {
        self.sessions
            .iter()
            .map(|(id, controller)| {
                let snapshot = controller.snapshot();
                SessionsView {
                    id: *id,
                    status: snapshot.status,
                    route: snapshot.selection.selected.or(snapshot.selection.last_used),
                    pending_input: snapshot.queue.map_or(0, |queue| queue.len()),
                    attention: self.attention.get(id).copied().unwrap_or_default(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use aox_api::{CoreHandle, SelectionSource};

    use super::*;

    fn controller() -> (SessionId, UiController) {
        let core = CoreHandle::mock().unwrap();
        let id = core.session_id();
        (id, UiController::attach(core, SelectionSource::Gui).0)
    }

    #[test]
    fn replacing_a_session_returns_the_existing_controller() {
        let (id, first) = controller();
        let (_, second) = controller();
        let mut host = UiHost::new();
        assert!(host.insert(id, first).is_none());
        assert!(host.get(&id).is_some());
        let mut replaced = host.insert(id, second).expect("previous controller");
        replaced.shutdown();
        assert!(host.set_active(id));
        assert!(host.active_controller().is_some());
        let controller = host.remove(&id).unwrap();
        drop(controller);
        assert!(host.get(&id).is_none());
        assert!(host.active.is_none());
    }

    #[test]
    fn drafts_and_attention_are_keyed_by_session() {
        let (id, controller) = controller();
        let mut host = UiHost::new();
        host.insert(id, controller);
        host.save_draft(id, "half a prompt");
        assert_eq!(host.take_draft(&id).as_deref(), Some("half a prompt"));
        assert!(host.take_draft(&id).is_none());
        host.set_attention(
            id,
            Attention {
                approval: true,
                ..Attention::default()
            },
        );
        assert!(host.attention[&id].any());
        let views = host.session_views();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].id, id);
        assert!(views[0].attention.approval);
    }
}
