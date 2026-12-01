//! Sandbox contracts and fail-closed providers.
#![forbid(unsafe_code)]

#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use aox_types::SessionId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NetworkPolicy {
    /// The sandbox makes no network promise. Windows confinement cannot
    /// restrict network access and reports it as unenforced.
    #[default]
    Unconfined,
    /// The command must not reach the network. A backend that cannot enforce
    /// this refuses to run the command.
    Deny,
}

impl NetworkPolicy {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unconfined => "unconfined",
            Self::Deny => "deny",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReadPolicy {
    /// Reads are not confined.
    #[default]
    Unrestricted,
    /// Reads must stay under the workspace and additional roots. A backend
    /// that cannot enforce this refuses to run the command.
    WorkspaceOnly,
}

impl ReadPolicy {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unrestricted => "unrestricted",
            Self::WorkspaceOnly => "workspace",
        }
    }
}

/// A confinement dimension the backend may not govern. `Write` is the mode's
/// promised file effect; the others are reported when a backend leaves them
/// open under a confined mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum SandboxDimension {
    Read,
    Network,
    Ipc,
}

impl SandboxDimension {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Network => "network",
            Self::Ipc => "ipc",
        }
    }
}

/// The complete confinement policy resolved for one execution. It is carried
/// per call: consumers may confine different calls under different policies,
/// and the provider treats the policy as fully specified.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SandboxExecutionPolicy {
    pub mode: SandboxMode,
    /// Absolute root directory that `workspace-write` may write under.
    pub workspace: PathBuf,
    /// Additional roots granted the same write access as the workspace.
    pub additional_roots: Vec<PathBuf>,
    /// The owning session, for audit and per-session backend state.
    pub session: Option<SessionId>,
    pub read: ReadPolicy,
    pub network: NetworkPolicy,
}

impl SandboxExecutionPolicy {
    #[must_use]
    pub fn new(mode: SandboxMode, workspace: impl Into<PathBuf>) -> Self {
        Self {
            mode,
            workspace: workspace.into(),
            additional_roots: Vec::new(),
            session: None,
            read: ReadPolicy::Unrestricted,
            network: NetworkPolicy::Unconfined,
        }
    }

    #[must_use]
    pub fn with_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.additional_roots = roots;
        self
    }

    #[must_use]
    pub fn with_session(mut self, session: Option<SessionId>) -> Self {
        self.session = session;
        self
    }

    #[must_use]
    pub fn with_read(mut self, read: ReadPolicy) -> Self {
        self.read = read;
        self
    }

    #[must_use]
    pub fn with_network(mut self, network: NetworkPolicy) -> Self {
        self.network = network;
        self
    }
}

/// Backward-compatible name for the per-call policy.
pub type SandboxPolicy = SandboxExecutionPolicy;

/// Rejects read or network restrictions that no backend in this crate can
/// enforce. A backend calls this before wrapping so a strict request fails
/// closed instead of running unconfined.
pub fn reject_unenforceable(policy: &SandboxExecutionPolicy) -> Result<(), SandboxError> {
    if policy.read == ReadPolicy::WorkspaceOnly {
        return Err(SandboxError::UnsupportedDimension("read"));
    }
    if policy.network == NetworkPolicy::Deny {
        return Err(SandboxError::UnsupportedDimension("network"));
    }
    Ok(())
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

/// Evidence that a sandbox runner failed before executing the wrapped command.
/// Exit status alone never proves runner failure: a configured exit code must
/// match, and a fatal signature must appear on one non-informational stderr
/// line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunnerFailureRule {
    /// Nonzero exit codes on which this rule may match; empty permits any.
    pub exit_codes: Vec<i32>,
    pub fatal_signatures: Vec<String>,
    /// Benign stderr lines excluded by exact, case-insensitive equality.
    pub informational_lines: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfinedArgv {
    pub argv: Vec<String>,
    pub enforcement: Enforcement,
    /// Dimensions this backend leaves unconfined under the requested mode.
    pub unenforced: Vec<SandboxDimension>,
    pub denial_signatures: Vec<String>,
    pub runner_failure_rules: Vec<RunnerFailureRule>,
}

impl ConfinedArgv {
    #[must_use]
    pub fn classify(&self, exit_code: Option<i32>, stderr: &str) -> SandboxOutcome {
        if exit_code == Some(0) {
            return SandboxOutcome::Allowed;
        }
        if let Some(code) = exit_code {
            for rule in &self.runner_failure_rules {
                if !rule.exit_codes.is_empty() && !rule.exit_codes.contains(&code) {
                    continue;
                }
                for line in stderr.lines() {
                    let line = line.trim();
                    if rule
                        .informational_lines
                        .iter()
                        .any(|info| info.eq_ignore_ascii_case(line))
                    {
                        continue;
                    }
                    let lower = line.to_ascii_lowercase();
                    if rule.fatal_signatures.iter().any(|signature| {
                        !signature.is_empty() && lower.contains(&signature.to_ascii_lowercase())
                    }) {
                        return SandboxOutcome::RunnerFailure;
                    }
                }
            }
        }
        let lower = stderr.to_ascii_lowercase();
        if self.denial_signatures.iter().any(|signature| {
            !signature.is_empty() && lower.contains(&signature.to_ascii_lowercase())
        }) {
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
        reject_unenforceable(policy)?;
        if policy.mode != SandboxMode::DangerFullAccess {
            return Err(SandboxError::Unavailable);
        }
        Ok(ConfinedArgv {
            argv: argv.to_vec(),
            enforcement: Enforcement::Full,
            unenforced: Vec::new(),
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
        reject_unenforceable(policy)?;
        if policy.mode != SandboxMode::DangerFullAccess {
            return Err(SandboxError::Unavailable);
        }
        Ok(ConfinedArgv {
            argv: argv.to_vec(),
            enforcement: Enforcement::Full,
            unenforced: Vec::new(),
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
        })
    }
}

/// Explicit fail-closed provider. Unix builds select it as the default until a
/// seatbelt or bubblewrap backend exists: every mode, including
/// danger-full-access, is refused instead of running unconfined.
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
        reject_unenforceable(policy)?;
        if policy.mode == SandboxMode::DangerFullAccess {
            return Ok(ConfinedArgv {
                argv: argv.to_vec(),
                enforcement: Enforcement::Full,
                unenforced: Vec::new(),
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
        push_policy_flags(&mut wrapped, policy);
        wrapped.push("--mode".to_string());
        wrapped.push(mode.to_string());
        wrapped.push("--".to_string());
        wrapped.extend(argv.iter().cloned());
        Ok(ConfinedArgv {
            argv: wrapped,
            enforcement: Enforcement::Partial,
            unenforced: vec![
                SandboxDimension::Read,
                SandboxDimension::Network,
                SandboxDimension::Ipc,
            ],
            denial_signatures: denial_signatures(),
            runner_failure_rules: runner_failure_rules(),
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
        reject_unenforceable(policy)?;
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
        push_policy_flags(&mut wrapped, policy);
        wrapped.push("--mode".to_string());
        wrapped.push(mode.to_string());
        wrapped.push("--".to_string());
        wrapped.extend(argv.iter().cloned());
        Ok(ConfinedArgv {
            argv: wrapped,
            enforcement: Enforcement::Partial,
            unenforced: vec![
                SandboxDimension::Read,
                SandboxDimension::Network,
                SandboxDimension::Ipc,
            ],
            denial_signatures: denial_signatures(),
            runner_failure_rules: runner_failure_rules(),
        })
    }
}

#[cfg(windows)]
fn push_policy_flags(wrapped: &mut Vec<String>, policy: &SandboxExecutionPolicy) {
    if let Some(session) = policy.session {
        wrapped.push("--session".to_string());
        wrapped.push(session.to_string());
    }
    wrapped.push("--network".to_string());
    wrapped.push(
        match policy.network {
            NetworkPolicy::Unconfined => "unconfined",
            NetworkPolicy::Deny => "deny",
        }
        .to_string(),
    );
    wrapped.push("--read".to_string());
    wrapped.push(
        match policy.read {
            ReadPolicy::Unrestricted => "unrestricted",
            ReadPolicy::WorkspaceOnly => "workspace",
        }
        .to_string(),
    );
}

#[cfg(windows)]
fn denial_signatures() -> Vec<String> {
    vec![
        "access is denied".to_string(),
        "unauthorizedaccessexception".to_string(),
        "permissiondenied".to_string(),
        "0x80070005".to_string(),
    ]
}

#[cfg(windows)]
fn runner_failure_rules() -> Vec<RunnerFailureRule> {
    vec![RunnerFailureRule {
        exit_codes: vec![127],
        fatal_signatures: vec!["aox-sandbox-win:".to_string()],
        informational_lines: Vec::new(),
    }]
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

/// The host sandbox provider. Windows resolves the restricted-token helper.
/// Unix intentionally selects [`UnavailableSandbox`] instead of falling back
/// to unconfined execution, so every shell, job, and stdio spawn fails closed
/// until a real OS backend is implemented (see `docs/cross-platform.md`).
#[must_use]
pub fn default_provider() -> Arc<dyn SandboxProvider> {
    #[cfg(windows)]
    {
        Arc::new(WindowsSandbox::discover())
    }
    #[cfg(not(windows))]
    {
        Arc::new(UnavailableSandbox)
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
            "--network",
            "roots precede the policy flags"
        );
    }

    #[test]
    fn windows_provider_carries_session_and_reports_unenforced_dimensions() {
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("aox-sandbox-win.exe");
        std::fs::write(&helper, b"stub").unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let session = SessionId::new();
        let sandbox = WindowsSandbox::new(&helper);
        let policy = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, &workspace)
            .with_session(Some(session));
        let wrapped = sandbox
            .confine(&["powershell.exe".to_string()], &policy)
            .unwrap();
        let session_index = wrapped
            .argv
            .iter()
            .position(|arg| arg == "--session")
            .expect("--session flag");
        assert_eq!(wrapped.argv[session_index + 1], session.to_string());
        assert!(wrapped
            .argv
            .windows(2)
            .any(|pair| pair == ["--network", "unconfined"]));
        assert!(wrapped
            .argv
            .windows(2)
            .any(|pair| pair == ["--read", "unrestricted"]));
        assert_eq!(
            wrapped.unenforced,
            vec![
                SandboxDimension::Read,
                SandboxDimension::Network,
                SandboxDimension::Ipc
            ]
        );
        assert_eq!(wrapped.enforcement, Enforcement::Partial);
        assert!(wrapped
            .denial_signatures
            .iter()
            .any(|signature| signature == "0x80070005"));
        assert_eq!(
            wrapped.classify(Some(127), "aox-sandbox-win: failed"),
            SandboxOutcome::RunnerFailure
        );
    }

    #[test]
    fn windows_provider_refuses_read_and_network_restrictions() {
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join("aox-sandbox-win.exe");
        std::fs::write(&helper, b"stub").unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let sandbox = WindowsSandbox::new(&helper);
        for (read, network, expected) in [
            (ReadPolicy::WorkspaceOnly, NetworkPolicy::Unconfined, "read"),
            (ReadPolicy::Unrestricted, NetworkPolicy::Deny, "network"),
        ] {
            let policy = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, &workspace)
                .with_read(read)
                .with_network(network);
            assert_eq!(
                sandbox.confine(&["powershell.exe".to_string()], &policy),
                Err(SandboxError::UnsupportedDimension(expected))
            );
        }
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
        assert!(!wrapped.denial_signatures.is_empty());
        assert_eq!(
            wrapped.classify(Some(1), "Access is denied"),
            SandboxOutcome::Denied
        );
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
            unenforced: Vec::new(),
            denial_signatures: vec!["access is denied".to_string()],
            runner_failure_rules: vec![RunnerFailureRule {
                exit_codes: vec![127],
                fatal_signatures: vec!["aox-sandbox-win:".to_string()],
                informational_lines: Vec::new(),
            }],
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

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;

    #[test]
    fn the_unix_default_provider_fails_closed() {
        let sandbox = default_provider();
        assert_eq!(sandbox.name(), "unavailable");
        assert!(!sandbox.available());
        for mode in [
            SandboxMode::ReadOnly,
            SandboxMode::WorkspaceWrite,
            SandboxMode::DangerFullAccess,
        ] {
            let policy = SandboxPolicy::new(mode, ".");
            assert_eq!(
                sandbox.confine(&["echo".to_string()], &policy),
                Err(SandboxError::Unavailable),
                "{mode:?} must fail closed on Unix"
            );
            assert_eq!(
                sandbox.confine_stdio(&["echo".to_string()], &policy),
                Err(SandboxError::Unavailable)
            );
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SandboxError {
    #[error("sandbox is unavailable for the requested mode")]
    Unavailable,
    #[error("invalid argv: {0}")]
    InvalidArgv(String),
    #[error("sandbox backend cannot enforce {0} confinement")]
    UnsupportedDimension(&'static str),
    #[error("AOX install directory is inside the workspace; move AOX outside the workspace before using workspace-write")]
    InstallInsideWorkspace,
}
