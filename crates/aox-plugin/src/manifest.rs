use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::PluginError;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const MANIFEST_SCHEMA_VERSION_V2: u32 = 2;
/// Highest plugin API this build understands. A manifest may target an older
/// API; a newer one is rejected during load.
pub const PLUGIN_API_VERSION: u32 = 1;
pub const MANIFEST_FILE: &str = "plugin.json";
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
pub const MAX_ENTRYPOINT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_TREE_FILES: usize = 4_096;
pub const MAX_TREE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_CONTRIBUTIONS_PER_KIND: usize = 64;
pub const MAX_CONTRIBUTION_REFS: usize = 192;
pub const MAX_PROMPT_SECTION_BYTES: usize = 8 * 1024;
pub const MAX_PROMPT_SECTIONS_BYTES: usize = 32 * 1024;
const MAX_CONTRIBUTION_PATH_BYTES: usize = 512;
const MAX_TREE_DEPTH: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    /// Relative path to the plugin executable inside the plugin directory.
    /// Required when the plugin exposes an executable surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub capabilities: PluginCapabilities,
    #[serde(default)]
    pub sandbox: PluginSandbox,
    /// Plugin API the manifest targets. Required for schema version 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<u32>,
    #[serde(default, skip_serializing_if = "PluginContributions::is_empty")]
    pub contributions: PluginContributions,
    /// Values the host asks the user for before starting the plugin. Secret
    /// values are stored in the registry and passed to the child environment,
    /// but never enter views, prompts, or diagnostics.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub user_config: BTreeMap<String, UserConfigField>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UserConfigField {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginCapabilities {
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub resources: bool,
    #[serde(default, alias = "prompts")]
    pub instructions: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub commands: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub skills: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub agents: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hooks: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub lsp: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub prompt_sections: bool,
}

impl PluginCapabilities {
    #[must_use]
    pub fn is_empty(self) -> bool {
        !self.tools
            && !self.resources
            && !self.instructions
            && !self.commands
            && !self.skills
            && !self.agents
            && !self.hooks
            && !self.lsp
            && !self.prompt_sections
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Relative references to data files and directories contributed by a plugin.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginContributions {
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub lsp: Vec<String>,
    #[serde(default)]
    pub prompt_sections: Vec<String>,
}

impl PluginContributions {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.skills.is_empty()
            && self.agents.is_empty()
            && self.hooks.is_empty()
            && self.lsp.is_empty()
            && self.prompt_sections.is_empty()
    }

    #[must_use]
    pub fn total_refs(&self) -> usize {
        self.commands.len()
            + self.skills.len()
            + self.agents.len()
            + self.hooks.len()
            + self.lsp.len()
            + self.prompt_sections.len()
    }
}

/// Validated contribution paths and bounded prompt text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedContributions {
    pub commands: Vec<PathBuf>,
    pub skills: Vec<PathBuf>,
    pub agents: Vec<PathBuf>,
    pub hooks: Vec<PathBuf>,
    pub lsp: Vec<PathBuf>,
    pub prompt_sections: Vec<PluginPromptSection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginPromptSection {
    pub name: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum PluginSandbox {
    #[default]
    ReadOnly,
    WorkspaceWrite,
    Off,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct PluginIdentity {
    pub id: String,
    pub manifest_sha256: String,
    pub entrypoint_sha256: String,
    pub tree_sha256: String,
}

#[derive(Clone, Debug)]
pub struct LoadedPlugin {
    pub manifest: PluginManifest,
    pub root: PathBuf,
    pub entrypoint: Option<PathBuf>,
    pub contributions: ResolvedContributions,
    pub identity: PluginIdentity,
}

impl PluginManifest {
    /// Loads a plugin directory and computes the manifest, entrypoint, and tree digests.
    pub fn load(path: &Path) -> Result<LoadedPlugin, PluginError> {
        let metadata = fs::metadata(path)
            .map_err(|error| PluginError::Manifest(format!("{}: {error}", path.display())))?;
        if !metadata.is_file() {
            return Err(PluginError::Manifest(format!(
                "{} is not a file",
                path.display()
            )));
        }
        if metadata.len() > MAX_MANIFEST_BYTES {
            return Err(PluginError::Manifest(format!(
                "{} exceeds the manifest size limit",
                path.display()
            )));
        }
        let bytes = fs::read(path)
            .map_err(|error| PluginError::Manifest(format!("{}: {error}", path.display())))?;
        let manifest: Self = serde_json::from_slice(&bytes)
            .map_err(|error| PluginError::Manifest(format!("{}: {error}", path.display())))?;
        manifest.validate()?;
        let root = path
            .parent()
            .ok_or_else(|| PluginError::Manifest("manifest has no parent directory".to_string()))?
            .canonicalize()
            .map_err(|error| PluginError::Manifest(format!("plugin root: {error}")))?;
        let entrypoint = match &manifest.entrypoint {
            Some(entrypoint) => Some(safe_entrypoint(&root, entrypoint)?),
            None => None,
        };
        let entrypoint_sha256 = match &entrypoint {
            Some(entrypoint) => hash_file(entrypoint)?,
            None => String::new(),
        };
        let tree_sha256 = hash_tree(&root)?;
        let contributions = resolve_contributions(&root, &manifest.contributions)?;
        let canonical = serde_json::to_vec(&manifest)
            .map_err(|error| PluginError::Manifest(error.to_string()))?;
        let manifest_sha256 = hex(Sha256::digest(canonical));
        Ok(LoadedPlugin {
            identity: PluginIdentity {
                id: manifest.id.clone(),
                manifest_sha256,
                entrypoint_sha256,
                tree_sha256,
            },
            manifest,
            root,
            entrypoint,
            contributions,
        })
    }

    fn validate(&self) -> Result<(), PluginError> {
        match self.schema_version {
            MANIFEST_SCHEMA_VERSION => {
                if self
                    .api_version
                    .is_some_and(|api| api != PLUGIN_API_VERSION)
                {
                    return Err(PluginError::Manifest(
                        "schema version 1 has an implicit plugin API version".to_string(),
                    ));
                }
                if !self.contributions.is_empty() || self.capabilities.has_contributions() {
                    return Err(PluginError::Manifest(
                        "contribution capabilities require schema version 2".to_string(),
                    ));
                }
            }
            MANIFEST_SCHEMA_VERSION_V2 => {
                let api = self.api_version.ok_or_else(|| {
                    PluginError::Manifest("schema version 2 requires an api_version".to_string())
                })?;
                if api == 0 || api > PLUGIN_API_VERSION {
                    return Err(PluginError::IncompatibleApi {
                        required: api,
                        supported: PLUGIN_API_VERSION,
                    });
                }
                self.validate_contributions()?;
            }
            version => {
                return Err(PluginError::Manifest(format!(
                    "unsupported plugin schema version {version}"
                )));
            }
        }
        if self.id.is_empty()
            || self.id.len() > 64
            || !self.id.chars().all(|character| {
                character.is_ascii_lowercase()
                    || character.is_ascii_digit()
                    || matches!(character, '-' | '_')
            })
            || self.id.contains("__")
            || self.id.starts_with('_')
            || self.id.ends_with('_')
        {
            return Err(PluginError::Manifest(
                "plugin id must be [a-z0-9_-], at most 64 characters, without __ or edge _"
                    .to_string(),
            ));
        }
        if self.name.trim().is_empty()
            || self.name.chars().count() > 128
            || self.name.chars().any(char::is_control)
        {
            return Err(PluginError::Manifest("invalid plugin name".to_string()));
        }
        if self.version.len() > 64
            || self.version.chars().any(char::is_control)
            || semver::Version::parse(&self.version).is_err()
        {
            return Err(PluginError::Manifest("invalid plugin version".to_string()));
        }
        if self.args.len() > 64
            || self
                .args
                .iter()
                .any(|argument| argument.len() > 4_096 || argument.contains('\0'))
        {
            return Err(PluginError::Manifest("invalid plugin args".to_string()));
        }
        if self.env.len() > 64 {
            return Err(PluginError::Manifest(
                "plugin env has too many entries".to_string(),
            ));
        }
        for (key, value) in &self.env {
            if key.is_empty()
                || key.len() > 128
                || key.contains('=')
                || key.contains('\0')
                || value.len() > 8_192
                || value.contains('\0')
            {
                return Err(PluginError::Manifest(format!(
                    "invalid plugin environment entry {key:?}"
                )));
            }
        }
        if self.capabilities.is_empty() {
            return Err(PluginError::Manifest(
                "plugin declares no capabilities".to_string(),
            ));
        }
        if self.user_config.len() > 32 {
            return Err(PluginError::Manifest(
                "plugin user config has too many entries".to_string(),
            ));
        }
        for (key, field) in &self.user_config {
            if key.is_empty()
                || key.len() > 128
                || !key
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '_')
                || key.starts_with(|character: char| character.is_ascii_digit())
                || field.description.len() > 512
                || field.description.chars().any(char::is_control)
            {
                return Err(PluginError::Manifest(format!(
                    "invalid plugin user config field {key:?}"
                )));
            }
        }
        if self.capabilities.has_executable_surface() && self.entrypoint.is_none() {
            return Err(PluginError::Manifest(
                "tools, resources, and instructions require an entrypoint".to_string(),
            ));
        }
        Ok(())
    }

    fn validate_contributions(&self) -> Result<(), PluginError> {
        let contributions = &self.contributions;
        if contributions.total_refs() > MAX_CONTRIBUTION_REFS {
            return Err(PluginError::Manifest(format!(
                "plugin has more than {MAX_CONTRIBUTION_REFS} contribution references"
            )));
        }
        let kinds: [(&str, &[String], bool, Option<&str>); 6] = [
            (
                "commands",
                &contributions.commands,
                self.capabilities.commands,
                Some("md"),
            ),
            (
                "skills",
                &contributions.skills,
                self.capabilities.skills,
                None,
            ),
            (
                "agents",
                &contributions.agents,
                self.capabilities.agents,
                Some("md"),
            ),
            (
                "hooks",
                &contributions.hooks,
                self.capabilities.hooks,
                Some("json"),
            ),
            (
                "lsp",
                &contributions.lsp,
                self.capabilities.lsp,
                Some("json"),
            ),
            (
                "prompt_sections",
                &contributions.prompt_sections,
                self.capabilities.prompt_sections,
                Some("md"),
            ),
        ];
        for (kind, refs, capability, extension) in kinds {
            if refs.len() > MAX_CONTRIBUTIONS_PER_KIND {
                return Err(PluginError::Manifest(format!(
                    "plugin has more than {MAX_CONTRIBUTIONS_PER_KIND} {kind} contributions"
                )));
            }
            if !refs.is_empty() && !capability {
                return Err(PluginError::Manifest(format!(
                    "plugin contributes {kind} without declaring the capability"
                )));
            }
            if refs.is_empty() && capability {
                return Err(PluginError::Manifest(format!(
                    "plugin declares the {kind} capability without contributions"
                )));
            }
            for reference in refs {
                validate_reference(reference, extension)?;
            }
        }
        Ok(())
    }
}

impl PluginCapabilities {
    #[must_use]
    pub fn has_contributions(self) -> bool {
        self.commands
            || self.skills
            || self.agents
            || self.hooks
            || self.lsp
            || self.prompt_sections
    }

    #[must_use]
    pub fn has_executable_surface(self) -> bool {
        self.tools || self.resources || self.instructions
    }
}

fn validate_reference(reference: &str, extension: Option<&str>) -> Result<(), PluginError> {
    if reference.is_empty()
        || reference.len() > MAX_CONTRIBUTION_PATH_BYTES
        || reference.contains(' ')
    {
        return Err(PluginError::Manifest(
            "contribution reference is empty or too long".to_string(),
        ));
    }
    let path = Path::new(reference);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(PluginError::Manifest(format!(
            "contribution reference {reference:?} must be relative without traversal"
        )));
    }
    if let Some(extension) = extension {
        let matches = path
            .extension()
            .is_some_and(|value| value.eq_ignore_ascii_case(extension));
        if !matches {
            return Err(PluginError::Manifest(format!(
                "contribution reference {reference:?} must end with .{extension}"
            )));
        }
    }
    Ok(())
}

fn resolve_contributions(
    root: &Path,
    contributions: &PluginContributions,
) -> Result<ResolvedContributions, PluginError> {
    let commands = resolve_files(root, &contributions.commands)?;
    let skills = contributions
        .skills
        .iter()
        .map(|reference| {
            let directory = resolve_path(root, reference)?;
            if !directory.is_dir() || !directory.join("SKILL.md").is_file() {
                return Err(PluginError::Manifest(format!(
                    "skill reference {reference:?} is not a directory containing SKILL.md"
                )));
            }
            Ok(directory)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let agents = resolve_files(root, &contributions.agents)?;
    let hooks = resolve_files(root, &contributions.hooks)?;
    let lsp = resolve_files(root, &contributions.lsp)?;
    let mut total = 0usize;
    let mut prompt_sections = Vec::new();
    for reference in &contributions.prompt_sections {
        let path = resolve_path(root, reference)?;
        let text = fs::read_to_string(&path).map_err(|error| {
            PluginError::Manifest(format!("prompt section {reference:?}: {error}"))
        })?;
        if text.contains(' ') {
            return Err(PluginError::Manifest(format!(
                "prompt section {reference:?} contains a NUL byte"
            )));
        }
        let text = truncate_utf8(text.trim(), MAX_PROMPT_SECTION_BYTES);
        if text.is_empty() {
            continue;
        }
        total += text.len();
        if total > MAX_PROMPT_SECTIONS_BYTES {
            return Err(PluginError::Manifest(format!(
                "prompt sections exceed {MAX_PROMPT_SECTIONS_BYTES} bytes"
            )));
        }
        prompt_sections.push(PluginPromptSection {
            name: path
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| reference.clone()),
            text,
        });
    }
    Ok(ResolvedContributions {
        commands,
        skills,
        agents,
        hooks,
        lsp,
        prompt_sections,
    })
}

fn resolve_files(root: &Path, references: &[String]) -> Result<Vec<PathBuf>, PluginError> {
    let mut paths = Vec::new();
    for reference in references {
        let path = resolve_path(root, reference)?;
        if !path.is_file() {
            return Err(PluginError::Manifest(format!(
                "contribution reference {reference:?} is not a file"
            )));
        }
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    Ok(paths)
}

fn resolve_path(root: &Path, reference: &str) -> Result<PathBuf, PluginError> {
    let path = root
        .join(Path::new(reference))
        .canonicalize()
        .map_err(|error| {
            PluginError::Manifest(format!("contribution reference {reference:?}: {error}"))
        })?;
    if !path.starts_with(root) {
        return Err(PluginError::Manifest(format!(
            "contribution reference {reference:?} escapes the plugin directory"
        )));
    }
    Ok(path)
}

fn truncate_utf8(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = 0;
    for (index, character) in text.char_indices() {
        if index + character.len_utf8() > limit {
            break;
        }
        end = index + character.len_utf8();
    }
    format!(
        "{}
[truncated]",
        &text[..end]
    )
}

fn safe_entrypoint(root: &Path, raw: &str) -> Result<PathBuf, PluginError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(PluginError::Manifest("empty plugin entrypoint".to_string()));
    }
    let relative = Path::new(raw);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(PluginError::Manifest(
            "plugin entrypoint must be a relative path without traversal".to_string(),
        ));
    }
    #[cfg(windows)]
    if !raw.to_ascii_lowercase().ends_with(".exe") {
        return Err(PluginError::Manifest(
            "plugin entrypoint must be a native .exe".to_string(),
        ));
    }
    let path = root.join(relative);
    let canonical = path
        .canonicalize()
        .map_err(|error| PluginError::Manifest(format!("plugin entrypoint: {error}")))?;
    if !canonical.starts_with(root) || !canonical.is_file() {
        return Err(PluginError::Manifest(
            "plugin entrypoint escapes the plugin directory or is not a file".to_string(),
        ));
    }
    let metadata = fs::metadata(&canonical)
        .map_err(|error| PluginError::Manifest(format!("plugin entrypoint: {error}")))?;
    if metadata.len() > MAX_ENTRYPOINT_BYTES {
        return Err(PluginError::Manifest(
            "plugin entrypoint exceeds the size limit".to_string(),
        ));
    }
    Ok(canonical)
}

fn hash_file(path: &Path) -> Result<String, PluginError> {
    let mut file =
        fs::File::open(path).map_err(|error| PluginError::Manifest(error.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| PluginError::Manifest(error.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(hasher.finalize()))
}

fn hash_tree(root: &Path) -> Result<String, PluginError> {
    let mut files = Vec::new();
    let mut entries = 0usize;
    let mut total = 0u64;
    collect_tree(root, root, 0, &mut entries, &mut total, &mut files)?;
    files.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    let mut hasher = Sha256::new();
    hasher.update(b"aox-plugin-tree-v1\0");
    hasher.update((files.len() as u64).to_le_bytes());
    for (relative, path) in files {
        let metadata = fs::metadata(&path)
            .map_err(|error| PluginError::Manifest(format!("{}: {error}", path.display())))?;
        hasher.update((relative.len() as u64).to_le_bytes());
        hasher.update(relative.as_bytes());
        hasher.update(metadata.len().to_le_bytes());
        let mut file = fs::File::open(&path)
            .map_err(|error| PluginError::Manifest(format!("{}: {error}", path.display())))?;
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| PluginError::Manifest(format!("{}: {error}", path.display())))?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    Ok(hex(hasher.finalize()))
}

fn collect_tree(
    root: &Path,
    directory: &Path,
    depth: usize,
    entries: &mut usize,
    total: &mut u64,
    files: &mut Vec<(String, PathBuf)>,
) -> Result<(), PluginError> {
    if depth > MAX_TREE_DEPTH {
        return Err(PluginError::Manifest(
            "plugin directory exceeds the depth limit".to_string(),
        ));
    }
    let reader = fs::read_dir(directory)
        .map_err(|error| PluginError::Manifest(format!("{}: {error}", directory.display())))?;
    for entry in reader {
        let entry = entry
            .map_err(|error| PluginError::Manifest(format!("{}: {error}", directory.display())))?;
        *entries += 1;
        if *entries > MAX_TREE_FILES {
            return Err(PluginError::Manifest(
                "plugin directory exceeds the entry limit".to_string(),
            ));
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| PluginError::Manifest(format!("{}: {error}", path.display())))?;
        if is_reparse(&metadata) {
            return Err(PluginError::Manifest(format!(
                "{} is a reparse point",
                path.display()
            )));
        }
        if metadata.is_dir() {
            collect_tree(root, &path, depth + 1, entries, total, files)?;
            continue;
        }
        if !metadata.is_file() {
            return Err(PluginError::Manifest(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        *total = total
            .checked_add(metadata.len())
            .ok_or_else(|| PluginError::Manifest("plugin directory is too large".to_string()))?;
        if *total > MAX_TREE_BYTES {
            return Err(PluginError::Manifest(
                "plugin directory exceeds the size limit".to_string(),
            ));
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| PluginError::Manifest("plugin path escapes its root".to_string()))?;
        let relative = relative
            .to_str()
            .ok_or_else(|| PluginError::Manifest("plugin path is not UTF-8".to_string()))?
            .replace('\\', "/");
        files.push((relative, path));
    }
    Ok(())
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
