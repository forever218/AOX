//! Single-interactive-frontend policy. A session has at most one interactive
//! owner; any additional frontend attaches as an observer and cannot mutate.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrontendRole {
    Interactive,
    Observer,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FrontendError {
    #[error("another frontend owns this session")]
    Locked,
    #[error("the frontend does not hold this session")]
    NotAttached,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrontendLease {
    pub id: u64,
    pub role: FrontendRole,
}

#[derive(Debug, Default)]
pub struct FrontendRegistry {
    owners: BTreeMap<String, u64>,
    next: u64,
}

impl FrontendRegistry {
    #[must_use]
    pub fn attach(&mut self, session: &str) -> FrontendLease {
        self.next = self.next.wrapping_add(1);
        let id = self.next;
        if self.owners.contains_key(session) {
            FrontendLease {
                id,
                role: FrontendRole::Observer,
            }
        } else {
            self.owners.insert(session.to_string(), id);
            FrontendLease {
                id,
                role: FrontendRole::Interactive,
            }
        }
    }

    pub fn detach(&mut self, session: &str, id: u64) {
        if self.owners.get(session) == Some(&id) {
            self.owners.remove(session);
        }
    }

    #[must_use]
    pub fn interactive(&self, session: &str) -> Option<u64> {
        self.owners.get(session).copied()
    }

    pub fn require_interactive(&self, session: &str, id: u64) -> Result<(), FrontendError> {
        match self.owners.get(session) {
            Some(owner) if *owner == id => Ok(()),
            Some(_) => Err(FrontendError::Locked),
            None => Err(FrontendError::NotAttached),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frontend_is_interactive_and_later_ones_observe() {
        let mut registry = FrontendRegistry::default();
        let first = registry.attach("session-a");
        assert_eq!(first.role, FrontendRole::Interactive);
        assert_eq!(registry.require_interactive("session-a", first.id), Ok(()));
        let second = registry.attach("session-a");
        assert_eq!(second.role, FrontendRole::Observer);
        assert_eq!(
            registry.require_interactive("session-a", second.id),
            Err(FrontendError::Locked)
        );
        assert_eq!(registry.interactive("session-a"), Some(first.id));

        registry.detach("session-a", first.id);
        assert_eq!(registry.interactive("session-a"), None);
        let third = registry.attach("session-a");
        assert_eq!(third.role, FrontendRole::Interactive);
        assert_eq!(
            registry.require_interactive("session-b", third.id),
            Err(FrontendError::NotAttached)
        );
    }
}
