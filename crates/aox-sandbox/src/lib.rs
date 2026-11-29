//! Sandbox contracts and fail-closed providers.
#![forbid(unsafe_code)]

#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkPolicy {
    Deny,
    Allow,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SandboxPolicy {
    pub mode: SandboxMode,
    pub workspace: PathBuf,
    /// Additional roots granted the same write access as the workspace.
    pub additional_roots: Vec<PathBuf>,
    pub network: NetworkPolicy,
}

impl SandboxPolicy {
    #[must_use]
    pub fn new(mode: SandboxMode, workspace: impl Into<PathBuf>) -> Self {
        Self {
            mode,
            workspace: workspace.into(),
            additional_roots: Vec::new(),
            network: NetworkPolicy::Deny,
        }
    }

    #[must_use]
    pub fn with_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.additional_roots = roots;
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Enforcement {
    Full,
    Partial,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxOutcome {
    Allowed,
    Denied,
    RunnerFailure,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfinedArgv {
    pub argv: Vec<String>,
    pub enforcement: Enforcement,
    pub denial_signatures: Vec<String>,
    pub runner_failure_rules: Vec<String>,
}

impl ConfinedArgv {
    #[must_use]
    pub fn classify(&self, exit_code: Option<i32>, stderr: &str) -> SandboxOutcome {
        if exit_code == Some(0) {
            return SandboxOutcome::Allowed;
        }
        let lower = stderr.to_ascii_lowercase();
        if exit_code == Some(127)
            && self
                .runner_failure_rules
                .iter()
                .any(|rule| lower.contains(&rule.to_ascii_lowercase()))
        {
            return SandboxOutcome::RunnerFailure;
        }
        if self
            .denial_signatures
            .iter()
            .any(|signature| lower.contains(&signature.to_ascii_lowercase()))
        {
            return SandboxOutcome::Denied;
        }
        SandboxOutcome::Unknown
    }
}

pub trait SandboxProvider: Send + Sync {
    fn name(&self) -> &str;

    /// Whether confined execution can be attempted. Diagnostics only; a real
    /// confine call still decides enforcement.
    fn available(&self) -> bool {
        false
    }

    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError>;

    /// Wraps an already-resolved native command for direct stdio forwarding.
    ///
    /// The default is fail-closed: providers that cannot forward stdio must
    /// return `Unavailable`.
    fn confine_stdio(
        &self,
        _argv: &[String],
        _policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        Err(SandboxError::Unavailable)
    }
}

/// Portable provider. It has no host confinement backend, so confined modes
/// fail closed; only an explicit danger-full-access call is allowed through.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalSandbox;

impl SandboxProvider for LocalSandbox {
    fn name(&self) -> &str {
        "portable"
    }

    fn available(&self) -> bool {
        false
    }

    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        if argv.is_empty() {
            return Err(SandboxError::InvalidArgv("empty command".to_string()));
        }
        if policy.mode != SandboxMode::DangerFullAccess {
            return Err(SandboxError::Unavailable);
        }
        Ok(ConfinedArgv {
            argv: argv.to_vec(),
            enforcement: Enforcement::Full,
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
        })
    }

    fn confine_stdio(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        if argv.is_empty() {
            return Err(SandboxError::InvalidArgv("empty command".to_string()));
        }
        if policy.mode != SandboxMode::DangerFullAccess {
            return Err(SandboxError::Unavailable);
        }
        Ok(ConfinedArgv {
            argv: argv.to_vec(),
            enforcement: Enforcement::Full,
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UnavailableSandbox;

impl SandboxProvider for UnavailableSandbox {
    fn name(&self) -> &str {
        "unavailable"
    }

    fn available(&self) -> bool {
        false
    }

    fn confine(
        &self,
        _argv: &[String],
        _policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        Err(SandboxError::Unavailable)
    }

    fn confine_stdio(
        &self,
        _argv: &[String],
        _policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        Err(SandboxError::Unavailable)
    }
}

#[cfg(windows)]
#[derive(Clone, Debug)]
pub struct WindowsSandbox {
    helper: Option<PathBuf>,
}

#[cfg(windows)]
impl WindowsSandbox {
    #[must_use]
    pub fn new(helper: impl Into<PathBuf>) -> Self {
        Self {
            helper: Some(helper.into()),
        }
    }

    #[must_use]
    pub fn discover() -> Self {
        Self {
            helper: discover_helper(),
        }
    }

    #[must_use]
    pub fn helper(&self) -> Option<&PathBuf> {
        self.helper.as_ref()
    }
}

#[cfg(windows)]
impl SandboxProvider for WindowsSandbox {
    fn name(&self) -> &str {
        "windows-restricted-token"
    }

    fn available(&self) -> bool {
        self.helper.as_ref().is_some_and(|helper| helper.is_file())
    }

    fn confine(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        if argv.is_empty() {
            return Err(SandboxError::InvalidArgv("empty command".to_string()));
        }
        if policy.mode == SandboxMode::DangerFullAccess {
            return Ok(ConfinedArgv {
                argv: argv.to_vec(),
                enforcement: Enforcement::Full,
                denial_signatures: Vec::new(),
                runner_failure_rules: Vec::new(),
            });
        }
        let helper = self.helper.as_ref().ok_or(SandboxError::Unavailable)?;
        if !helper.is_file() {
            return Err(SandboxError::Unavailable);
        }
        let workspace = policy
            .workspace
            .canonicalize()
            .map_err(|_| SandboxError::Unavailable)?;
        if policy.mode == SandboxMode::WorkspaceWrite {
            ensure_install_outside_workspace(&workspace, self.helper.as_deref())?;
        }
        let mode = match policy.mode {
            SandboxMode::ReadOnly => "read-only",
            SandboxMode::WorkspaceWrite => "workspace-write",
            SandboxMode::DangerFullAccess => unreachable!(),
        };
        let mut wrapped = vec![
            helper.to_string_lossy().to_string(),
            "--workspace".to_string(),
            workspace.to_string_lossy().to_string(),
        ];
        for root in &policy.additional_roots {
            let root = root.canonicalize().map_err(|_| SandboxError::Unavailable)?;
            wrapped.push("--root".to_string());
            wrapped.push(root.to_string_lossy().to_string());
        }
        wrapped.push("--mode".to_string());
        wrapped.push(mode.to_string());
        wrapped.push("--".to_string());
        wrapped.extend(argv.iter().cloned());
        Ok(ConfinedArgv {
            argv: wrapped,
            enforcement: Enforcement::Partial,
            denial_signatures: vec![
                "access is denied".to_string(),
                "unauthorizedaccessexception".to_string(),
                "permissiondenied".to_string(),
            ],
            runner_failure_rules: vec!["aox-sandbox-win:".to_string()],
        })
    }

    fn confine_stdio(
        &self,
        argv: &[String],
        policy: &SandboxPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        if argv.is_empty() {
            return Err(SandboxError::InvalidArgv("empty command".to_string()));
        }
        if policy.mode == SandboxMode::DangerFullAccess {
            return Err(SandboxError::Unavailable);
        }
        let helper = self.helper.as_ref().ok_or(SandboxError::Unavailable)?;
        if !helper.is_file() {
            return Err(SandboxError::Unavailable);
        }
        let workspace = policy
            .workspace
            .canonicalize()
            .map_err(|_| SandboxError::Unavailable)?;
        if policy.mode == SandboxMode::WorkspaceWrite {
            ensure_install_outside_workspace(&workspace, self.helper.as_deref())?;
        }
        let program = std::path::Path::new(&argv[0]);
        let absolute = program.is_absolute()
            && program.is_file()
            && program
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
        if !absolute {
            return Err(SandboxError::InvalidArgv(
                "sandboxed stdio requires an absolute .exe command".to_string(),
            ));
        }
        let mode = match policy.mode {
            SandboxMode::ReadOnly => "read-only",
            SandboxMode::WorkspaceWrite => "workspace-write",
            SandboxMode::DangerFullAccess => unreachable!(),
        };
        let mut wrapped = vec![
            helper.to_string_lossy().to_string(),
            "--stdio".to_string(),
            "--workspace".to_string(),
            workspace.to_string_lossy().to_string(),
        ];
        for root in &policy.additional_roots {
            let root = root.canonicalize().map_err(|_| SandboxError::Unavailable)?;
            wrapped.push("--root".to_string());
            wrapped.push(root.to_string_lossy().to_string());
        }
        wrapped.push("--mode".to_string());
        wrapped.push(mode.to_string());
        wrapped.push("--".to_string());
        wrapped.extend(argv.iter().cloned());
        Ok(ConfinedArgv {
            argv: wrapped,
            enforcement: Enforcement::Partial,
            denial_signatures: Vec::new(),
            runner_failure_rules: vec!["aox-sandbox-win:".to_string()],
        })
    }
}

#[cfg(windows)]
fn ensure_install_outside_workspace(
    workspace: &Path,
    helper: Option<&Path>,
) -> Result<(), SandboxError> {
    let mut installs = Vec::new();
    if let Ok(current) = std::env::current_exe() {
        if let Some(parent) = current.parent() {
            installs.push(parent.to_path_buf());
        }
    }
    if let Some(helper) = helper.and_then(|path| path.parent()) {
        installs.push(helper.to_path_buf());
    }
    for install in installs {
        if let Ok(install) = install.canonicalize() {
            if install.starts_with(workspace) {
                return Err(SandboxError::InstallInsideWorkspace);
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn discover_helper() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AOX_SANDBOX_WIN") {
        return Some(PathBuf::from(path));
    }
    let current = std::env::current_exe().ok()?;
    let mut candidates = Vec::new();
    if let Some(parent) = current.parent() {
        candidates.push(parent.join("aox-sandbox-win.exe"));
        if let Some(grandparent) = parent.parent() {
            candidates.push(grandparent.join("aox-sandbox-win.exe"));
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

#[must_use]
pub fn default_provider() -> Arc<dyn SandboxProvider> {
    #[cfg(windows)]
    {
        Arc::new(WindowsSandbox::discover())
    }
    #[cfg(not(windows))]
    {
        Arc::new(LocalSandbox)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_provider_wraps_workspace_and_mode() {
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("aox-sandbox-win.exe");
        std::fs::write(&helper, b"stub").unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let sandbox = WindowsSandbox::new(&helper);
        let wrapped = sandbox
            .confine(
                &[
                    "powershell.exe".to_string(),
                    "-Command".to_string(),
                    "echo hi".to_string(),
                ],
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace),
            )
            .unwrap();
        assert_eq!(wrapped.argv[0], helper.to_string_lossy());
        assert!(wrapped.argv.contains(&"--workspace".to_string()));
        assert!(wrapped.argv.contains(&"workspace-write".to_string()));
        assert_eq!(wrapped.argv.last().unwrap(), "echo hi");
        assert_eq!(wrapped.enforcement, Enforcement::Partial);
    }

    #[test]
    fn windows_provider_wraps_additional_roots() {
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("aox-sandbox-win.exe");
        std::fs::write(&helper, b"stub").unwrap();
        let workspace = temp.path().join("workspace");
        let extra = temp.path().join("extra");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&extra).unwrap();
        let sandbox = WindowsSandbox::new(&helper);
        let policy = SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace)
            .with_roots(vec![extra.clone()]);
        let wrapped = sandbox
            .confine(&["powershell.exe".to_string()], &policy)
            .unwrap();
        let root_index = wrapped
            .argv
            .iter()
            .position(|arg| arg == "--root")
            .expect("--root flag");
        assert_eq!(
            wrapped.argv[root_index + 1],
            extra.canonicalize().unwrap().to_string_lossy()
        );
        assert_eq!(
            wrapped.argv[root_index + 2],
            "--mode",
            "roots precede the mode flag"
        );
    }

    #[test]
    fn windows_provider_wraps_stdio_without_a_shell() {
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("aox-sandbox-win.exe");
        std::fs::write(&helper, b"stub").unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let program = temp.path().join("server.exe");
        std::fs::write(&program, b"stub").unwrap();
        let sandbox = WindowsSandbox::new(&helper);
        let wrapped = sandbox
            .confine_stdio(
                &[program.to_string_lossy().to_string()],
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace),
            )
            .unwrap();
        assert_eq!(wrapped.argv[0], helper.to_string_lossy());
        assert_eq!(wrapped.argv[1], "--stdio");
        assert!(wrapped.argv.contains(&"--workspace".to_string()));
        assert!(wrapped.argv.contains(&"workspace-write".to_string()));
        assert_eq!(wrapped.argv.last().unwrap(), &program.to_string_lossy());
        assert_eq!(wrapped.enforcement, Enforcement::Partial);
    }

    #[test]
    fn windows_provider_rejects_non_native_stdio_commands() {
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("aox-sandbox-win.exe");
        std::fs::write(&helper, b"stub").unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let script = temp.path().join("server.cmd");
        std::fs::write(&script, b"stub").unwrap();
        let sandbox = WindowsSandbox::new(&helper);
        let error = sandbox
            .confine_stdio(
                &[script.to_string_lossy().to_string()],
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace),
            )
            .unwrap_err();
        assert!(matches!(error, SandboxError::InvalidArgv(_)));
    }

    #[test]
    fn workspace_write_refuses_an_in_workspace_install() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let helper = workspace.join("aox-sandbox-win.exe");
        std::fs::write(&helper, b"stub").unwrap();
        let sandbox = WindowsSandbox::new(&helper);
        let error = sandbox
            .confine(
                &["powershell.exe".to_string()],
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, &workspace),
            )
            .unwrap_err();
        assert_eq!(error, SandboxError::InstallInsideWorkspace);
    }

    #[test]
    fn windows_provider_fails_closed_without_a_helper() {
        let sandbox = WindowsSandbox::new("Z:/missing/aox-sandbox-win.exe");
        let error = sandbox
            .confine(
                &["powershell.exe".to_string()],
                &SandboxPolicy::new(SandboxMode::WorkspaceWrite, "."),
            )
            .unwrap_err();
        assert_eq!(error, SandboxError::Unavailable);
    }

    #[test]
    fn denial_markers_apply_only_to_failed_commands() {
        let confined = ConfinedArgv {
            argv: vec!["powershell.exe".to_string()],
            enforcement: Enforcement::Partial,
            denial_signatures: vec!["access is denied".to_string()],
            runner_failure_rules: vec!["aox-sandbox-win:".to_string()],
        };
        assert_eq!(
            confined.classify(Some(1), "Access is denied"),
            SandboxOutcome::Denied
        );
        assert_eq!(
            confined.classify(Some(127), "aox-sandbox-win: failed"),
            SandboxOutcome::RunnerFailure
        );
        assert_eq!(confined.classify(Some(0), "ok"), SandboxOutcome::Allowed);
        assert_eq!(
            confined.classify(Some(0), "Access is denied"),
            SandboxOutcome::Allowed
        );
    }

    #[test]
    fn danger_full_access_never_calls_the_helper() {
        let sandbox = WindowsSandbox::new("Z:/missing/aox-sandbox-win.exe");
        let wrapped = sandbox
            .confine(
                &["powershell.exe".to_string()],
                &SandboxPolicy::new(SandboxMode::DangerFullAccess, "."),
            )
            .unwrap();
        assert_eq!(wrapped.argv, ["powershell.exe"]);
        assert_eq!(wrapped.enforcement, Enforcement::Full);
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SandboxError {
    #[error("sandbox is unavailable for the requested mode")]
    Unavailable,
    #[error("invalid argv: {0}")]
    InvalidArgv(String),
    #[error("AOX install directory is inside the workspace; move AOX outside the workspace before using workspace-write")]
    InstallInsideWorkspace,
}
