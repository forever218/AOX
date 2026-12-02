//! Logical focus shared by renderers. Geometry, hover, pressed state, native
//! terminal focus, IME, and cursor placement stay renderer-local.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::action::ActionRef;
use crate::overlay::OverlayId;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct FocusId(String);

impl FocusId {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for FocusId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for FocusId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for FocusId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct FocusScopeId(String);

impl FocusScopeId {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for FocusScopeId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for FocusScopeId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for FocusScopeId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusScopeKind {
    Shell,
    Surface,
    Modal,
    Popup,
    Panel,
}

impl FocusScopeKind {
    #[must_use]
    pub fn exclusive(self) -> bool {
        matches!(self, Self::Surface | Self::Modal | Self::Popup)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestorePolicy {
    #[default]
    ToTrigger,
    Remembered,
    Initial,
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusRole {
    Editor,
    List,
    Table,
    Tabs,
    Button,
    Chip,
    Dialog,
    Pane,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FocusTarget {
    pub id: FocusId,
    pub order: u16,
    pub role: FocusRole,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionRef>,
}

impl FocusTarget {
    #[must_use]
    pub fn new(id: impl Into<FocusId>, role: FocusRole) -> Self {
        Self {
            id: id.into(),
            order: 0,
            role,
            enabled: true,
            label_key: None,
            action: None,
        }
    }

    #[must_use]
    pub fn with_order(mut self, order: u16) -> Self {
        self.order = order;
        self
    }

    #[must_use]
    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    #[must_use]
    pub fn with_action(mut self, action: ActionRef) -> Self {
        self.action = Some(action);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FocusScope {
    pub id: FocusScopeId,
    pub kind: FocusScopeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<FocusId>,
    #[serde(default)]
    pub restore: RestorePolicy,
    pub targets: Vec<FocusTarget>,
}

impl FocusScope {
    #[must_use]
    pub fn new(id: impl Into<FocusScopeId>, kind: FocusScopeKind) -> Self {
        Self {
            id: id.into(),
            kind,
            initial: None,
            restore: RestorePolicy::ToTrigger,
            targets: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_targets(mut self, targets: Vec<FocusTarget>) -> Self {
        self.targets = targets;
        self
    }

    #[must_use]
    pub fn with_initial(mut self, id: impl Into<FocusId>) -> Self {
        self.initial = Some(id.into());
        self
    }

    fn target(&self, id: &FocusId) -> Option<&FocusTarget> {
        self.targets.iter().find(|target| &target.id == id)
    }

    fn enabled(&self, id: &FocusId) -> bool {
        self.target(id).is_some_and(|target| target.enabled)
    }

    fn first_enabled(&self) -> Option<FocusId> {
        let mut targets = self.targets.iter().enumerate().collect::<Vec<_>>();
        targets.sort_by_key(|(index, target)| (target.order, *index));
        targets
            .into_iter()
            .find(|(_, target)| target.enabled)
            .map(|(_, target)| target.id.clone())
    }

    fn ordered(&self) -> Vec<&FocusTarget> {
        let mut targets = self.targets.iter().enumerate().collect::<Vec<_>>();
        targets.sort_by_key(|(index, target)| (target.order, *index));
        targets.into_iter().map(|(_, target)| target).collect()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FocusChange {
    pub from: Option<FocusId>,
    pub to: Option<FocusId>,
    pub scope: FocusScopeId,
    pub epoch: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FocusError {
    #[error("unknown focus target: {0}")]
    UnknownTarget(FocusId),
    #[error("focus target is outside the active scope")]
    NotInActiveScope,
    #[error("focus target is disabled")]
    Disabled,
    #[error("the scope has no enabled target")]
    NoEnabledTarget,
}

#[derive(Default)]
pub struct FocusManager {
    scopes: BTreeMap<FocusScopeId, FocusScope>,
    stack: Vec<FocusScopeId>,
    active: Option<FocusId>,
    remembered: BTreeMap<FocusScopeId, FocusId>,
    triggers: BTreeMap<FocusScopeId, FocusId>,
    epoch: u64,
}

impl FocusManager {
    #[must_use]
    pub fn new(shell: FocusScope) -> Self {
        let mut scopes = BTreeMap::new();
        scopes.insert(shell.id.clone(), shell);
        let stack = scopes.keys().cloned().collect();
        Self {
            scopes,
            stack,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn active(&self) -> Option<&FocusId> {
        self.active.as_ref()
    }

    #[must_use]
    pub fn active_scope(&self) -> Option<&FocusScopeId> {
        self.stack.last()
    }

    #[must_use]
    pub fn remembered(&self, scope: &FocusScopeId) -> Option<&FocusId> {
        self.remembered.get(scope)
    }

    /// Scope ids from bottom to top of the focus stack.
    #[must_use]
    pub fn scope_ids(&self) -> &[FocusScopeId] {
        &self.stack
    }

    #[must_use]
    pub fn scope(&self, id: &FocusScopeId) -> Option<&FocusScope> {
        self.scopes.get(id)
    }

    pub fn update_scope(&mut self, scope: FocusScope) {
        let id = scope.id.clone();
        self.scopes.insert(id.clone(), scope);
        let still_valid = self
            .active
            .as_ref()
            .is_some_and(|active| self.scope_contains(&id, active));
        if !still_valid && self.active_scope() == Some(&id) {
            self.active = self.fallback_within(&id);
        }
    }

    /// Opens a scope, capturing the current active target as the trigger.
    pub fn open_scope(&mut self, scope: FocusScope) -> Result<(), FocusError> {
        let id = scope.id.clone();
        if let Some(active) = self.active.clone() {
            self.triggers.insert(id.clone(), active);
        }
        self.scopes.insert(id.clone(), scope);
        if !self.stack.contains(&id) {
            self.stack.push(id.clone());
        }
        self.active = self.initial_for(&id).or_else(|| self.fallback_within(&id));
        self.epoch = self.epoch.wrapping_add(1);
        Ok(())
    }

    /// Closes a scope and restores focus using its policy.
    pub fn close_scope(&mut self, id: &FocusScopeId) -> Option<FocusChange> {
        let scope = self.scopes.get(id).cloned()?;
        let from = self.active.clone();
        self.scopes.remove(id);
        self.stack.retain(|scope_id| scope_id != id);
        let trigger = match scope.restore {
            RestorePolicy::None => None,
            RestorePolicy::ToTrigger => self.triggers.remove(id),
            RestorePolicy::Remembered => self.remembered.get(id).cloned(),
            RestorePolicy::Initial => scope.initial.clone(),
        }
        .filter(|target| self.is_available(target));
        let restore = trigger
            .or_else(|| {
                self.active_scope()
                    .and_then(|parent| self.remembered.get(parent).cloned())
            })
            .filter(|target| self.is_available(target))
            .or_else(|| {
                self.active_scope()
                    .and_then(|parent| self.fallback_within(parent))
            });
        self.active = restore;
        self.epoch = self.epoch.wrapping_add(1);
        let scope_id = self
            .active_scope()
            .cloned()
            .unwrap_or_else(|| FocusScopeId::new("shell"));
        Some(FocusChange {
            from,
            to: self.active.clone(),
            scope: scope_id,
            epoch: self.epoch,
        })
    }

    pub fn focus(&mut self, id: &FocusId) -> Result<(), FocusError> {
        let Some(scope_id) = self.scope_for(id) else {
            return Err(FocusError::UnknownTarget(id.clone()));
        };
        if let Some(active_scope) = self.active_scope() {
            let active_scope = self.scopes.get(active_scope).expect("active scope exists");
            if active_scope.kind.exclusive() && scope_id != active_scope.id {
                return Err(FocusError::NotInActiveScope);
            }
        }
        let target = self
            .scopes
            .get(&scope_id)
            .expect("scope exists")
            .target(id)
            .ok_or_else(|| FocusError::UnknownTarget(id.clone()))?;
        if !target.enabled {
            self.active = Some(id.clone());
            return Err(FocusError::Disabled);
        }
        self.active = Some(id.clone());
        self.remembered.insert(scope_id, id.clone());
        self.epoch = self.epoch.wrapping_add(1);
        Ok(())
    }

    pub fn focus_next(&mut self) -> Result<Option<FocusId>, FocusError> {
        self.traverse(1)
    }

    pub fn focus_prev(&mut self) -> Result<Option<FocusId>, FocusError> {
        self.traverse(-1)
    }

    pub fn blur(&mut self) {
        self.active = None;
        self.epoch = self.epoch.wrapping_add(1);
    }

    fn traverse(&mut self, delta: isize) -> Result<Option<FocusId>, FocusError> {
        let Some(scope_id) = self.active_scope().cloned() else {
            return Ok(None);
        };
        let scope = self.scopes.get(&scope_id).expect("active scope exists");
        let enabled = scope
            .ordered()
            .into_iter()
            .filter(|target| target.enabled)
            .map(|target| &target.id)
            .collect::<Vec<_>>();
        if enabled.is_empty() {
            return Err(FocusError::NoEnabledTarget);
        }
        let current = self
            .active
            .as_ref()
            .and_then(|active| enabled.iter().position(|id| *id == active));
        let next = match current {
            Some(index) => (index as isize + delta).rem_euclid(enabled.len() as isize) as usize,
            None if delta >= 0 => 0,
            None => enabled.len() - 1,
        };
        let id = enabled[next].clone();
        self.active = Some(id.clone());
        self.remembered.insert(scope_id, id.clone());
        self.epoch = self.epoch.wrapping_add(1);
        Ok(Some(id))
    }

    fn initial_for(&self, scope_id: &FocusScopeId) -> Option<FocusId> {
        let scope = self.scopes.get(scope_id)?;
        scope
            .initial
            .clone()
            .filter(|target| scope.enabled(target))
            .or_else(|| {
                self.remembered
                    .get(scope_id)
                    .filter(|target| scope.enabled(target))
                    .cloned()
            })
    }

    fn fallback_within(&self, scope_id: &FocusScopeId) -> Option<FocusId> {
        let scope = self.scopes.get(scope_id)?;
        self.remembered
            .get(scope_id)
            .filter(|target| scope.enabled(target))
            .cloned()
            .or_else(|| scope.first_enabled())
    }

    fn scope_contains(&self, scope_id: &FocusScopeId, target: &FocusId) -> bool {
        self.scopes
            .get(scope_id)
            .is_some_and(|scope| scope.target(target).is_some())
    }

    fn scope_for(&self, target: &FocusId) -> Option<FocusScopeId> {
        self.scopes
            .iter()
            .find(|(_, scope)| scope.target(target).is_some())
            .map(|(id, _)| id.clone())
    }

    fn is_available(&self, target: &FocusId) -> bool {
        self.scope_for(target)
            .and_then(|scope| self.scopes.get(&scope).map(|scope| scope.enabled(target)))
            .unwrap_or(false)
    }
}

/// Maps an overlay to the focus scope that owns it.
#[must_use]
pub fn scope_for_overlay(id: &OverlayId) -> FocusScopeId {
    FocusScopeId::new(format!("overlay:{}", id.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(id: &str, order: u16) -> FocusTarget {
        FocusTarget::new(id, FocusRole::Button).with_order(order)
    }

    fn shell_scope(targets: Vec<FocusTarget>) -> FocusScope {
        FocusScope::new("shell", FocusScopeKind::Shell)
            .with_targets(targets)
            .with_initial("shell.composer")
    }

    fn popup() -> FocusScope {
        FocusScope::new("overlay:model-picker", FocusScopeKind::Popup)
            .with_targets(vec![target("picker.search", 0), target("picker.rows", 1)])
            .with_initial("picker.search")
    }

    #[test]
    fn closing_a_modal_restores_the_trigger() {
        let mut manager = FocusManager::new(shell_scope(vec![
            target("shell.composer", 0),
            target("shell.model", 1),
        ]));
        manager.focus(&FocusId::new("shell.composer")).unwrap();
        manager.open_scope(popup()).unwrap();
        assert_eq!(manager.active().map(FocusId::as_str), Some("picker.search"));
        let change = manager
            .close_scope(&FocusScopeId::new("overlay:model-picker"))
            .expect("close");
        assert_eq!(
            change.to.as_ref().map(FocusId::as_str),
            Some("shell.composer")
        );
        assert_eq!(
            manager.active().map(FocusId::as_str),
            Some("shell.composer")
        );
    }

    #[test]
    fn tab_skips_disabled_targets_and_traps_in_the_modal() {
        let mut manager = FocusManager::new(shell_scope(vec![
            target("shell.composer", 0),
            target("shell.model", 1),
        ]));
        manager.focus(&FocusId::new("shell.composer")).unwrap();
        manager
            .open_scope(
                FocusScope::new("overlay:approval", FocusScopeKind::Modal)
                    .with_targets(vec![
                        target("approval.deny", 0),
                        target("approval.allow", 1).disabled(),
                        target("approval.always", 2),
                    ])
                    .with_initial("approval.deny"),
            )
            .unwrap();
        assert_eq!(
            manager.focus_next().unwrap().as_ref().map(FocusId::as_str),
            Some("approval.always")
        );
        assert_eq!(
            manager.focus_next().unwrap().as_ref().map(FocusId::as_str),
            Some("approval.deny")
        );
    }

    #[test]
    fn focus_behind_a_modal_is_rejected() {
        let mut manager = FocusManager::new(shell_scope(vec![target("shell.composer", 0)]));
        manager.focus(&FocusId::new("shell.composer")).unwrap();
        manager.open_scope(popup()).unwrap();
        assert_eq!(
            manager.focus(&FocusId::new("shell.composer")),
            Err(FocusError::NotInActiveScope)
        );
        assert_eq!(manager.active().map(FocusId::as_str), Some("picker.search"));
    }

    #[test]
    fn a_removed_trigger_falls_back_to_the_parent() {
        let mut manager = FocusManager::new(shell_scope(vec![
            target("shell.composer", 0),
            target("shell.model", 1),
        ]));
        manager.focus(&FocusId::new("shell.composer")).unwrap();
        manager.open_scope(popup()).unwrap();
        manager.update_scope(shell_scope(vec![target("shell.model", 1)]));
        let change = manager
            .close_scope(&FocusScopeId::new("overlay:model-picker"))
            .expect("close");
        assert_eq!(change.to.as_ref().map(FocusId::as_str), Some("shell.model"));
    }
}
