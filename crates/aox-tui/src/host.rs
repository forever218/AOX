//! Keeps switched-away sessions and their core threads alive.

use aox_api::SessionId;

use crate::app::App;

#[derive(Default)]
pub struct SessionHost {
    apps: Vec<App>,
}

impl SessionHost {
    pub fn park(&mut self, app: App) {
        self.apps.push(app);
    }

    pub fn take(&mut self, session: SessionId) -> Option<App> {
        let index = self
            .apps
            .iter()
            .position(|app| app.session_id() == Some(session))?;
        Some(self.apps.remove(index))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.apps.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.apps.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::keymap::Action;
    use aox_api::{CoreHandle, QueueView};
    use aox_i18n::{I18n, Locale};

    use super::*;

    #[test]
    fn parked_apps_keep_their_state_and_identity() {
        let core = CoreHandle::mock().unwrap();
        let id = core.session_id();
        let mut app = App::new(I18n::new(Locale::EnUs).unwrap()).with_core(core);
        app.input = "draft text".to_string();
        app.queue = QueueView::default();
        let mut host = SessionHost::default();
        host.park(app);
        assert_eq!(host.len(), 1);
        let app = host.take(id).expect("hosted app");
        assert_eq!(app.session_id(), Some(id));
        assert_eq!(app.input, "draft text");
        assert!(host.is_empty());
        assert!(host.take(id).is_none());
    }

    #[test]
    fn parked_sessions_keep_working() {
        let core = CoreHandle::mock().unwrap();
        let id = core.session_id();
        let mut app = App::new(I18n::new(Locale::EnUs).unwrap()).with_core(core);
        app.input = "background".to_string();
        app.cursor = app.input.len();
        app.handle_action(Action::Submit);
        let mut host = SessionHost::default();
        host.park(app);
        std::thread::sleep(Duration::from_millis(300));
        let mut app = host.take(id).expect("hosted app");
        app.drain_events();
        assert!(app
            .messages
            .iter()
            .any(|message| message.text() == "Mock reply: background"));
    }
}
