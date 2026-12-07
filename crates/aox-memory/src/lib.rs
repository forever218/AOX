//! Project instructions and session memory (P5)
#![forbid(unsafe_code)]

mod context;
mod instructions;
mod memory;
mod provider;
mod session;

pub use provider::{LocalMemory, MemoryProvider};

pub use context::{
    conditional_rule_messages, memory_index_messages, memory_index_messages_for_trust,
    post_compact_messages, post_compact_messages_for_trust, project_instructions_body,
    recall_message, recall_message_excluding, surfaced_memories, touched_paths,
    MEMORY_INDEX_SOURCE, MEMORY_RECALL_SOURCE, RECENT_FILES_SOURCE, RULE_SOURCE_PREFIX,
};
pub use instructions::{
    load_project_instructions, InstructionFile, Instructions, InstructionsError, MAX_INCLUDE_DEPTH,
    MAX_INSTRUCTION_BYTES,
};
pub use memory::{
    MemoryHeader, MemoryMatch, MemoryStore, MemoryType, MAX_INDEX_BYTES, MAX_INDEX_LINES,
    MAX_MEMORY_FILES, MAX_RECALL_BYTES, MAX_RECALL_FILES, MAX_RECALL_FILE_BYTES, MEMORY_DIR,
    MEMORY_INDEX,
};
pub use session::{
    current_session_memory, session_memory, session_memory_digest, session_title,
    write_session_memory, write_session_memory_if_changed, SessionMemoryWrite,
    MAX_SESSION_MEMORY_BYTES, SESSION_MEMORY_DIR, SESSION_MEMORY_EVENT, SESSION_MEMORY_FILE,
};

pub(crate) fn truncate_utf8(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = 0usize;
    for (index, character) in text.char_indices() {
        if index + character.len_utf8() > limit {
            break;
        }
        end = index + character.len_utf8();
    }
    format!("{}\n[truncated]", &text[..end])
}
