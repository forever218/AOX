//! Ordered, id-addressed plain-Rust settings patches and named profiles.

use std::collections::BTreeMap;
use std::sync::Arc;

use aox_config::ProfilePlan;
use aox_types::PermissionMode;

use crate::{CoreError, CoreSettings};

/// One typed patch over core settings. Patches are registered by stable id
/// and applied in the order named by a profile.
pub trait SettingsPatch: Send + Sync {
    fn id(&self) -> &'static str;
    fn apply(&self, settings: &mut CoreSettings);
}

/// A profile that was applied, with one snapshot per patch for reversal.
#[derive(Clone, Debug)]
pub struct AppliedProfile {
    pub name: String,
    patches: Vec<AppliedPatch>,
}

#[derive(Clone, Debug)]
struct AppliedPatch {
    id: String,
    before: CoreSettings,
}

impl AppliedProfile {
    pub fn patch_ids(&self) -> impl Iterator<Item = &str> {
        self.patches.iter().map(|patch| patch.id.as_str())
    }

    /// Restores settings to the state before the first patch. Patches are
    /// reversed newest-first, so each entry's lifetime is independently
    /// reversible.
    pub fn revert(&mut self, settings: &mut CoreSettings) {
        for patch in self.patches.iter().rev() {
            *settings = patch.before.clone();
        }
        self.patches.clear();
    }
}

/// The patch ids known to this runtime.
pub struct ProfileRegistry {
    patches: BTreeMap<&'static str, Arc<dyn SettingsPatch>>,
}

impl Default for ProfileRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl ProfileRegistry {
    #[must_use]
    pub fn builtin() -> Self {
        let mut registry = Self {
            patches: BTreeMap::new(),
        };
        for patch in [
            Arc::new(ProviderPatch {
                id: "provider.anthropic",
                provider: "anthropic",
            }) as Arc<dyn SettingsPatch>,
            Arc::new(ProviderPatch {
                id: "provider.openai",
                provider: "openai",
            }),
            Arc::new(ModelPatch {
                id: "model.sonnet",
                model: "claude-sonnet-5-5",
            }),
            Arc::new(ModelPatch {
                id: "model.haiku",
                model: "claude-haiku-5-5",
            }),
            Arc::new(ReadOnlyTools),
            Arc::new(PermissionPatch {
                id: "policy.manual",
                mode: PermissionMode::Default,
            }),
            Arc::new(PermissionPatch {
                id: "policy.auto",
                mode: PermissionMode::Auto,
            }),
        ] {
            registry.insert(patch);
        }
        registry
    }

    pub fn insert(&mut self, patch: Arc<dyn SettingsPatch>) {
        self.patches.insert(patch.id(), patch);
    }

    pub fn apply(
        &self,
        settings: &mut CoreSettings,
        plan: ProfilePlan,
    ) -> Result<AppliedProfile, CoreError> {
        for id in &plan.patches {
            if !self.patches.contains_key(id.as_str()) {
                return Err(CoreError::Config(format!("unknown profile patch id: {id}")));
            }
        }
        let mut applied = Vec::with_capacity(plan.patches.len());
        for id in &plan.patches {
            let patch = self
                .patches
                .get(id.as_str())
                .expect("patch ids were validated");
            let before = settings.clone();
            patch.apply(settings);
            applied.push(AppliedPatch {
                id: id.clone(),
                before,
            });
        }
        settings.profile = Some(plan.name.clone());
        Ok(AppliedProfile {
            name: plan.name,
            patches: applied,
        })
    }
}

/// Resolves and applies the requested profile, falling back to the settings'
/// selected profile. Unknown names and patch ids fail closed.
pub fn apply_profile(
    settings: &mut CoreSettings,
    requested: Option<&str>,
) -> Result<Option<AppliedProfile>, CoreError> {
    let plan = aox_config::resolve_profile(&settings.profiles, requested)
        .map_err(|error| CoreError::Config(error.to_string()))?;
    let Some(plan) = plan else {
        return Ok(None);
    };
    ProfileRegistry::builtin().apply(settings, plan).map(Some)
}

struct ProviderPatch {
    id: &'static str,
    provider: &'static str,
}

impl SettingsPatch for ProviderPatch {
    fn id(&self) -> &'static str {
        self.id
    }

    fn apply(&self, settings: &mut CoreSettings) {
        settings.provider = self.provider.to_string();
    }
}

struct ModelPatch {
    id: &'static str,
    model: &'static str,
}

impl SettingsPatch for ModelPatch {
    fn id(&self) -> &'static str {
        self.id
    }

    fn apply(&self, settings: &mut CoreSettings) {
        settings.model = self.model.to_string();
    }
}

struct ReadOnlyTools;

impl SettingsPatch for ReadOnlyTools {
    fn id(&self) -> &'static str {
        "tools.read-only"
    }

    fn apply(&self, settings: &mut CoreSettings) {
        for tool in ["read_file", "list_dir", "glob", "grep"] {
            push_unique(&mut settings.allow, tool);
        }
        for tool in ["write_file", "edit_file", "shell"] {
            push_unique(&mut settings.deny, tool);
        }
    }
}

struct PermissionPatch {
    id: &'static str,
    mode: PermissionMode,
}

impl SettingsPatch for PermissionPatch {
    fn id(&self) -> &'static str {
        self.id
    }

    fn apply(&self, settings: &mut CoreSettings) {
        settings.permission_mode = self.mode;
    }
}

fn push_unique(entries: &mut Vec<String>, value: &str) {
    if !entries.iter().any(|entry| entry == value) {
        entries.push(value.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_config::{ProfileDefinition, ProfilesSettings};

    fn profile_settings() -> ProfilesSettings {
        ProfilesSettings {
            active: None,
            definitions: BTreeMap::from([
                (
                    "review".to_string(),
                    ProfileDefinition {
                        patches: vec![
                            "provider.anthropic".to_string(),
                            "model.sonnet".to_string(),
                            "tools.read-only".to_string(),
                            "policy.manual".to_string(),
                        ],
                    },
                ),
                (
                    "broken".to_string(),
                    ProfileDefinition {
                        patches: vec!["missing.patch".to_string()],
                    },
                ),
            ]),
        }
    }

    #[test]
    fn a_profile_overlays_provider_model_tools_and_policy() {
        let mut settings = CoreSettings {
            profiles: profile_settings(),
            ..CoreSettings::default()
        };
        let applied = apply_profile(&mut settings, Some("review"))
            .unwrap()
            .unwrap();
        assert_eq!(settings.provider, "anthropic");
        assert_eq!(settings.model, "claude-sonnet-5-5");
        assert_eq!(settings.permission_mode, PermissionMode::Default);
        assert!(settings.allow.iter().any(|tool| tool == "read_file"));
        assert!(settings.deny.iter().any(|tool| tool == "shell"));
        assert_eq!(applied.name, "review");
        assert_eq!(applied.patch_ids().count(), 4);
    }

    #[test]
    fn reverting_restores_each_entry() {
        let mut settings = CoreSettings {
            profiles: profile_settings(),
            ..CoreSettings::default()
        };
        let before = format!("{settings:?}");
        let mut applied = apply_profile(&mut settings, Some("review"))
            .unwrap()
            .unwrap();
        applied.revert(&mut settings);
        assert_eq!(format!("{settings:?}"), before);
    }

    #[test]
    fn unknown_patch_ids_fail_without_mutating() {
        let mut settings = CoreSettings {
            profiles: profile_settings(),
            ..CoreSettings::default()
        };
        let before = format!("{settings:?}");
        let error = apply_profile(&mut settings, Some("broken")).unwrap_err();
        assert!(error.to_string().contains("unknown profile patch id"));
        assert_eq!(format!("{settings:?}"), before);
    }
}
