use std::collections::BTreeSet;
use std::path::Path;

use aox_session::{SessionEvent, SurfaceRow};
use aox_types::Message;

use crate::context::{
    conditional_rule_messages, memory_index_messages, memory_index_messages_for_trust,
    post_compact_messages, post_compact_messages_for_trust, project_instructions_body,
    recall_message, recall_message_excluding, touched_paths,
};
use crate::session::{
    current_session_memory, session_memory, write_session_memory_if_changed, SessionMemoryWrite,
};

/// Project instructions and session memory. The default reads the project's
/// `AGENTS.md`, memory index, conditional rules, and session summary from disk;
/// a host may replace the source without changing how messages enter the log.
pub trait MemoryProvider: Send + Sync {
    fn project_instructions(&self, workspace: &Path) -> Option<String> {
        project_instructions_body(workspace)
    }

    fn index_messages(&self, workspace: &Path) -> Vec<Message> {
        memory_index_messages(workspace)
    }

    fn index_messages_for_trust(&self, workspace: &Path, project_trusted: bool) -> Vec<Message> {
        if project_trusted {
            self.index_messages(workspace)
        } else {
            Vec::new()
        }
    }

    fn conditional_rules(&self, workspace: &Path, touched: &[String]) -> Vec<Message> {
        conditional_rule_messages(workspace, touched)
    }

    fn post_compact(
        &self,
        workspace: &Path,
        events: &[SessionEvent],
        surface: &[SurfaceRow],
    ) -> Vec<Message> {
        post_compact_messages(workspace, events, surface)
    }

    fn post_compact_for_trust(
        &self,
        workspace: &Path,
        events: &[SessionEvent],
        surface: &[SurfaceRow],
        project_trusted: bool,
    ) -> Vec<Message> {
        if project_trusted {
            self.post_compact(workspace, events, surface)
        } else {
            Vec::new()
        }
    }

    fn recall(&self, workspace: &Path, query: &str) -> Option<Message> {
        recall_message(workspace, query)
    }

    fn recall_for(
        &self,
        workspace: &Path,
        query: &str,
        already_surfaced: &BTreeSet<String>,
        project_trusted: bool,
    ) -> Option<Message> {
        if project_trusted && already_surfaced.is_empty() {
            self.recall(workspace, query)
        } else {
            recall_message_excluding(workspace, query, already_surfaced, project_trusted)
        }
    }

    fn touched_paths(&self, events: &[SessionEvent], workspace: &Path) -> Vec<String> {
        touched_paths(events, workspace)
    }

    fn session_memory(&self, events: &[SessionEvent]) -> String {
        session_memory(events)
    }

    fn current_session_memory(&self, events: &[SessionEvent]) -> Option<String> {
        current_session_memory(events)
    }

    fn write_session_memory_if_changed(
        &self,
        session_dir: &Path,
        events: &[SessionEvent],
    ) -> std::io::Result<Option<SessionMemoryWrite>> {
        write_session_memory_if_changed(session_dir, events)
    }
}

/// The built-in provider: project files and the local session summary.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalMemory;

impl MemoryProvider for LocalMemory {
    fn index_messages_for_trust(&self, workspace: &Path, project_trusted: bool) -> Vec<Message> {
        memory_index_messages_for_trust(workspace, project_trusted)
    }

    fn post_compact_for_trust(
        &self,
        workspace: &Path,
        events: &[SessionEvent],
        surface: &[SurfaceRow],
        project_trusted: bool,
    ) -> Vec<Message> {
        post_compact_messages_for_trust(workspace, events, surface, project_trusted)
    }

    fn recall_for(
        &self,
        workspace: &Path,
        query: &str,
        already_surfaced: &BTreeSet<String>,
        project_trusted: bool,
    ) -> Option<Message> {
        recall_message_excluding(workspace, query, already_surfaced, project_trusted)
    }
}
