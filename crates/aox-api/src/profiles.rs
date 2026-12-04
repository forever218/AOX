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
    before: CoreSettings,
}

#[derive(Clone, Debug)]
struct AppliedPatch {
    id: String,
}

impl AppliedProfile {
    pub fn patch_ids(&self) -> impl Iterator<Item = &str> {
        self.patches.iter().map(|patch| patch.id.as_str())
    }

    /// Restores the exact pre-profile settings, including capability-derived
    /// fields.
    pub fn revert(&mut self, settings: &mut CoreSettings) {
        *settings = self.before.clone();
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

    pub fn validate(&self, ids: &[String]) -> Result<(), CoreError> {
        for id in ids {
            if !self.patches.contains_key(id.as_str()) {
                return Err(CoreError::Config(format!("unknown profile patch id: {id}")));
            }
        }
        Ok(())
    }

    pub fn apply(
        &self,
        settings: &mut CoreSettings,
        plan: ProfilePlan,
    ) -> Result<AppliedProfile, CoreError> {
        self.validate(&plan.patches)?;
        let before = settings.clone();
        let applied = plan
            .patches
            .iter()
            .map(|id| AppliedPatch { id: id.clone() })
            .collect::<Vec<_>>();
        for id in &plan.patches {
            let patch = self
                .patches
                .get(id.as_str())
                .expect("patch ids were validated");
            patch.apply(settings);
        }
        settings.profile = Some(plan.name.clone());
        Ok(AppliedProfile {
            name: plan.name,
            patches: applied,
            before,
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
    let registry = ProfileRegistry::builtin();
    registry.validate(&plan.patches)?;
    let resolved = crate::capabilities::resolve(settings, &plan.capabilities)?;
    let before = settings.clone();
    crate::capabilities::apply(settings, resolved);
    let mut applied = registry.apply(settings, plan)?;
    applied.before = before;
    Ok(Some(applied))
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
                        ..Default::default()
                    },
                ),
                (
                    "broken".to_string(),
                    ProfileDefinition {
                        patches: vec!["missing.patch".to_string()],
                        ..Default::default()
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

    #[cfg(test)]
    mod capability_tests {
        use super::*;
        use crate::plugin_contrib::{PluginContribution, PluginState};
        use aox_config::{ProfileDefinition, ProfilesSettings};
        use aox_hooks::{HookConfig, HookEvent};
        use aox_lsp::LspServerConfig;
        use std::collections::BTreeMap;

        fn hook(id: &str) -> HookConfig {
            HookConfig {
                event: HookEvent::PreToolUse,
                id: Some(id.to_string()),
                matcher: None,
                command: "noop".to_string(),
                http: None,
                prompt: None,
                timeout_ms: 1_000,
            }
        }

        fn plugin(id: &str, mcp: &str, lsp: &str, root: &str) -> PluginContribution {
            PluginContribution {
                plugin_id: id.to_string(),
                mcp_servers: vec![aox_mcp::ServerConfig::new(mcp, "plugin-host")],
                hooks: vec![hook(&format!("plugin:{id}/hooks.json#0"))],
                lsp: vec![LspServerConfig::new(lsp, "plugin-lsp")],
                skill_roots: vec![std::path::PathBuf::from(root).join("skills")],
                agent_files: vec![std::path::PathBuf::from(root).join("agents/one.md")],
                command_files: vec![std::path::PathBuf::from(root).join("commands/one.md")],
                prompt_sections: vec![aox_plugin::PluginPromptSection {
                    name: format!("{id}:context"),
                    text: format!("{id} context"),
                }],
            }
        }

        fn workspace() -> tempfile::TempDir {
            let temp = tempfile::TempDir::new().unwrap();
            for name in ["alpha", "beta"] {
                let root = temp.path().join(".aox/skills").join(name);
                std::fs::create_dir_all(&root).unwrap();
                std::fs::write(
                    root.join("SKILL.md"),
                    format!("---\nname: {name}\ndescription: {name} skill\n---\nBody\n"),
                )
                .unwrap();
            }
            temp
        }

        fn profile(caps: ProfileDefinition) -> ProfilesSettings {
            ProfilesSettings {
                active: Some("focused".to_string()),
                definitions: BTreeMap::from([("focused".to_string(), caps)]),
            }
        }

        fn base_settings(temp: &tempfile::TempDir) -> CoreSettings {
            CoreSettings {
                workspace: temp.path().to_path_buf(),
                trust_project: true,
                hooks: vec![hook("fmt")],
                mcp_servers: vec![aox_mcp::ServerConfig::new("docs", "docs-host")],
                lsp_servers: vec![LspServerConfig::new("rust", "rust-analyzer")],
                plugin_contributions: vec![
                    plugin(
                        "one",
                        "plugin-one",
                        "plugin-one-lsp",
                        &temp.path().join("p1").to_string_lossy(),
                    ),
                    plugin(
                        "two",
                        "plugin-two",
                        "plugin-two-lsp",
                        &temp.path().join("p2").to_string_lossy(),
                    ),
                ],
                enabled_plugin_ids: vec!["one".to_string(), "two".to_string()],
                plugin_states: vec![
                    PluginState {
                        id: "one".to_string(),
                        enabled: true,
                        loaded: true,
                        error: None,
                    },
                    PluginState {
                        id: "two".to_string(),
                        enabled: true,
                        loaded: true,
                        error: None,
                    },
                ],
                ..CoreSettings::default()
            }
        }

        #[test]
        fn a_composed_profile_selects_orders_and_reverts() {
            let temp = workspace();
            let mut settings = base_settings(&temp);
            settings.profiles = profile(ProfileDefinition {
                patches: vec!["policy.manual".to_string()],
                plugins: Some(vec!["two".to_string(), "one".to_string()]),
                mcp_servers: Some(vec!["plugin-two".to_string(), "docs".to_string()]),
                hooks: Some(vec![
                    "plugin:two/hooks.json#0".to_string(),
                    "fmt".to_string(),
                ]),
                skills: Some(vec!["beta".to_string(), "alpha".to_string()]),
                agents: Some(vec!["review".to_string()]),
            });
            let before = format!("{settings:?}");
            let mut applied = apply_profile(&mut settings, None).unwrap().unwrap();
            assert_eq!(
                settings
                    .mcp_servers
                    .iter()
                    .map(|server| server.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["plugin-two", "docs"]
            );
            assert_eq!(
                settings
                    .hooks
                    .iter()
                    .map(|hook| hook.id.as_deref().unwrap_or(""))
                    .collect::<Vec<_>>(),
                vec!["plugin:two/hooks.json#0", "fmt"]
            );
            assert_eq!(
                settings
                    .lsp_servers
                    .iter()
                    .map(|server| server.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["rust", "plugin-two-lsp", "plugin-one-lsp"]
            );
            assert_eq!(
                settings
                    .plugin_contributions
                    .iter()
                    .map(|plugin| plugin.plugin_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["two", "one"]
            );
            assert_eq!(settings.permission_mode, PermissionMode::Default);
            assert_eq!(
                settings.profile_selection.skills,
                Some(vec!["beta".to_string(), "alpha".to_string()])
            );
            applied.revert(&mut settings);
            assert_eq!(format!("{settings:?}"), before);
        }

        #[test]
        fn unknown_refs_fail_without_mutation() {
            let temp = workspace();
            let cases = [
                (
                    ProfileDefinition {
                        patches: Vec::new(),
                        plugins: Some(vec!["missing".to_string()]),
                        ..Default::default()
                    },
                    "unknown plugin",
                ),
                (
                    ProfileDefinition {
                        patches: Vec::new(),
                        mcp_servers: Some(vec!["missing".to_string()]),
                        ..Default::default()
                    },
                    "unknown MCP server",
                ),
                (
                    ProfileDefinition {
                        patches: Vec::new(),
                        hooks: Some(vec!["missing".to_string()]),
                        ..Default::default()
                    },
                    "unknown config hook",
                ),
                (
                    ProfileDefinition {
                        patches: Vec::new(),
                        skills: Some(vec!["missing".to_string()]),
                        ..Default::default()
                    },
                    "unknown selected skill",
                ),
                (
                    ProfileDefinition {
                        patches: Vec::new(),
                        agents: Some(vec!["missing".to_string()]),
                        ..Default::default()
                    },
                    "unknown selected agent preset",
                ),
            ];
            for (definition, expected) in cases {
                let mut settings = base_settings(&temp);
                settings.profiles = profile(definition);
                let before = format!("{settings:?}");
                let error = apply_profile(&mut settings, None).unwrap_err();
                assert!(error.to_string().contains(expected), "{error}");
                assert_eq!(format!("{settings:?}"), before);
            }
        }

        #[test]
        fn a_disabled_plugin_ref_fails_distinctly() {
            let temp = workspace();
            let mut settings = base_settings(&temp);
            settings.plugin_states.push(PluginState {
                id: "off".to_string(),
                enabled: false,
                loaded: false,
                error: None,
            });
            settings.profiles = profile(ProfileDefinition {
                patches: Vec::new(),
                plugins: Some(vec!["off".to_string()]),
                ..Default::default()
            });
            let error = apply_profile(&mut settings, None).unwrap_err();
            assert!(error.to_string().contains("disabled plugin"), "{error}");
        }

        #[test]
        fn an_empty_plugin_list_removes_plugin_items_but_keeps_config() {
            let temp = workspace();
            let mut settings = base_settings(&temp);
            settings.profiles = profile(ProfileDefinition {
                patches: Vec::new(),
                plugins: Some(Vec::new()),
                ..Default::default()
            });
            apply_profile(&mut settings, None).unwrap();
            assert_eq!(settings.hooks.len(), 1);
            assert_eq!(settings.hooks[0].id.as_deref(), Some("fmt"));
            assert_eq!(settings.mcp_servers.len(), 1);
            assert_eq!(settings.mcp_servers[0].name, "docs");
            assert!(settings.plugin_contributions.is_empty());
        }
    }
}
