//! Windows restricted-token shell and stdio runner. This is the only AOX crate
//! that uses Win32 unsafe; callers pass a workspace, optional additional roots,
//! and a mode, and the helper confines writes to those roots plus a private
//! temp directory.

#![cfg_attr(not(windows), allow(dead_code, unused_imports))]

#[cfg(windows)]
mod acl;
#[cfg(windows)]
mod sid;
#[cfg(windows)]
mod spawn;
#[cfg(windows)]
mod token;
#[cfg(windows)]
mod win;

#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use anyhow::{anyhow, Context, Result};
#[cfg(windows)]
use windows::Win32::Security::{WinWorldSid, PSID};

fn main() {
    #[cfg(not(windows))]
    {
        eprintln!("aox-sandbox-win: Windows only");
        std::process::exit(127);
    }
    #[cfg(windows)]
    {
        match run() {
            Ok(code) => std::process::exit(code),
            Err(error) => {
                eprintln!("aox-sandbox-win: {error:#}");
                std::process::exit(127);
            }
        }
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    ReadOnly,
    WorkspaceWrite,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NetworkArg {
    Unconfined,
    Deny,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReadArg {
    Unrestricted,
    Workspace,
}

#[cfg(windows)]
struct Args {
    workspace: PathBuf,
    roots: Vec<PathBuf>,
    temp: Option<PathBuf>,
    mode: Mode,
    /// Non-secret session attribution; only safe characters are accepted.
    session: Option<String>,
    network: NetworkArg,
    read: ReadArg,
    stdio: bool,
    argv: Vec<String>,
}

#[cfg(windows)]
fn run() -> Result<i32> {
    let args = parse_args()?;
    // Defense in depth: the provider refuses these before wrapping, and the
    // runner refuses again rather than silently dropping a requested boundary.
    check_enforceable(&args)?;
    let workspace = args
        .workspace
        .canonicalize()
        .with_context(|| format!("failed to resolve workspace {}", args.workspace.display()))?;
    if !workspace.is_dir() {
        return Err(anyhow!(
            "workspace is not a directory: {}",
            workspace.display()
        ));
    }
    let mut roots = Vec::new();
    for root in &args.roots {
        let root = root
            .canonicalize()
            .with_context(|| format!("failed to resolve root {}", root.display()))?;
        if !root.is_dir() {
            return Err(anyhow!("root is not a directory: {}", root.display()));
        }
        roots.push(root);
    }
    let cwd = if args.stdio {
        stdio_cwd(&workspace, &roots)?
    } else {
        child_cwd(&workspace, &roots)
    };
    let world = sid::well_known(WinWorldSid)?;
    let world_raw = world.as_psid();
    let mut owned = vec![world];

    let (temp, _temp_guard) = prepare_temp(
        &workspace,
        &roots,
        args.temp.as_deref(),
        args.session.as_deref(),
    )?;
    let temp_sid = sid::from_string(&sid::temp_sid(&temp))?;
    let temp_sid_raw = temp_sid.as_psid();
    owned.push(temp_sid);
    acl::grant_write(&temp, temp_sid_raw, world_raw)?;
    set_temp_environment(&temp);

    let mut write_sids = vec![temp_sid_raw];
    if args.mode == Mode::WorkspaceWrite {
        let workspace_sid = sid::from_string(&sid::write_sid(&workspace))?;
        let workspace_sid_raw = workspace_sid.as_psid();
        owned.push(workspace_sid);
        acl::grant_write(&workspace, workspace_sid_raw, world_raw)?;
        let _ = acl::ensure_subtree_low_labels(&workspace, Some(&cwd), workspace_sid_raw);
        protect_control_paths(&workspace, Some(&cwd), workspace_sid_raw);
        write_sids.insert(0, workspace_sid_raw);
        for root in &roots {
            let root_sid = sid::from_string(&sid::write_sid(root))?;
            let root_sid_raw = root_sid.as_psid();
            owned.push(root_sid);
            acl::grant_write(root, root_sid_raw, world_raw)?;
            let _ = acl::ensure_subtree_low_labels(root, Some(&cwd), root_sid_raw);
            protect_control_paths(root, Some(&cwd), root_sid_raw);
            write_sids.insert(0, root_sid_raw);
        }
    }

    let restricted = token::Token::create(
        &write_sids,
        world_raw,
        temp_sid_raw,
        &workspace,
        &temp,
        &roots,
        args.mode == Mode::WorkspaceWrite,
    )?;
    let exit_code = if args.stdio {
        spawn::run_stdio(
            restricted.raw(),
            restricted.desktop_override(),
            &args.argv,
            &cwd,
        )
    } else {
        spawn::run(
            restricted.raw(),
            restricted.desktop_override(),
            &args.argv,
            &cwd,
        )
    };
    drop(owned);
    exit_code
}

#[cfg(windows)]
fn protect_control_paths(root: &Path, cwd: Option<&Path>, write_sid: PSID) {
    let aox = root.join(".aox");
    if let Ok(metadata) = std::fs::symlink_metadata(&aox) {
        if !is_reparse(&metadata) {
            let _ = acl::protect_path(&aox, write_sid);
        }
    }

    let mut git_candidates = vec![root.join(".git")];
    if let Some(cwd) = cwd {
        if cwd.starts_with(root) && cwd != root {
            git_candidates.push(cwd.join(".git"));
        }
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            if name.to_str().is_some_and(|text| {
                matches!(
                    text.to_ascii_lowercase().as_str(),
                    ".aox" | ".git" | "node_modules" | "target"
                )
            }) {
                continue;
            }
            let sub = entry.path();
            if !is_reparse_path(&sub) {
                git_candidates.push(sub.join(".git"));
            }
        }
    }
    git_candidates.sort();
    git_candidates.dedup();

    for git_path in git_candidates {
        let Ok(metadata) = std::fs::symlink_metadata(&git_path) else {
            continue;
        };
        if is_reparse(&metadata) {
            continue;
        }
        if metadata.is_file() {
            // Submodule / worktree `.git` pointer file stays read-only.
            let _ = acl::protect_path(&git_path, write_sid);
        } else if metadata.is_dir() {
            // Keep `.git/` writable for normal git state (index, refs, objects)
            // while locking code-execution / escape surfaces (`config`, `hooks`).
            let _ = acl::remove_deny_write(&git_path, write_sid);
            let _ = acl::ensure_low_label(&git_path);
            for protected in [git_path.join("config"), git_path.join("hooks")] {
                if let Ok(child_meta) = std::fs::symlink_metadata(&protected) {
                    if !is_reparse(&child_meta) {
                        let _ = acl::protect_path(&protected, write_sid);
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
pub(crate) fn is_reparse_path(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| is_reparse(&metadata))
}

#[cfg(windows)]
fn check_enforceable(args: &Args) -> Result<()> {
    if args.network == NetworkArg::Deny {
        return Err(anyhow!(
            "network confinement is not supported by this backend"
        ));
    }
    if args.read == ReadArg::Workspace {
        return Err(anyhow!("read confinement is not supported by this backend"));
    }
    Ok(())
}

#[cfg(windows)]
fn parse_args() -> Result<Args> {
    parse_args_from(std::env::args().skip(1))
}

#[cfg(windows)]
fn parse_args_from(iter: impl Iterator<Item = String>) -> Result<Args> {
    let mut workspace = None;
    let mut roots = Vec::new();
    let mut temp = None;
    let mut mode = None;
    let mut session = None;
    let mut network = NetworkArg::Unconfined;
    let mut read = ReadArg::Unrestricted;
    let mut stdio = false;
    let mut argv = Vec::new();
    let mut iter = iter;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--stdio" => {
                stdio = true;
            }
            "--root" => {
                roots.push(PathBuf::from(
                    iter.next().context("--root requires a path")?,
                ));
            }
            "--temp" => {
                temp = Some(PathBuf::from(
                    iter.next().context("--temp requires a path")?,
                ));
            }
            "--workspace" => {
                workspace = Some(PathBuf::from(
                    iter.next().context("--workspace requires a path")?,
                ));
            }
            "--session" => {
                let value = iter.next().context("--session requires an id")?;
                if value.is_empty()
                    || value.len() > 64
                    || !value
                        .chars()
                        .all(|character| character.is_ascii_alphanumeric() || character == '-')
                {
                    return Err(anyhow!("invalid session id"));
                }
                session = Some(value);
            }
            "--network" => {
                let value = iter.next().context("--network requires a value")?;
                network = match value.as_str() {
                    "unconfined" => NetworkArg::Unconfined,
                    "deny" => NetworkArg::Deny,
                    other => return Err(anyhow!("unknown network policy: {other}")),
                };
            }
            "--read" => {
                let value = iter.next().context("--read requires a value")?;
                read = match value.as_str() {
                    "unrestricted" => ReadArg::Unrestricted,
                    "workspace" => ReadArg::Workspace,
                    other => return Err(anyhow!("unknown read policy: {other}")),
                };
            }
            "--mode" => {
                let value = iter.next().context("--mode requires a value")?;
                mode = Some(match value.as_str() {
                    "read-only" => Mode::ReadOnly,
                    "workspace-write" => Mode::WorkspaceWrite,
                    other => return Err(anyhow!("unknown sandbox mode: {other}")),
                });
            }
            "--" => {
                argv.extend(iter);
                break;
            }
            other => return Err(anyhow!("unexpected argument: {other}")),
        }
    }
    if argv.is_empty() {
        return Err(anyhow!("missing command after --"));
    }
    Ok(Args {
        workspace: workspace.context("--workspace is required")?,
        roots,
        temp,
        mode: mode.context("--mode is required")?,
        session,
        network,
        read,
        stdio,
        argv,
    })
}

#[cfg(windows)]
fn is_under_allowed_root(path: &Path, workspace: &Path, roots: &[PathBuf]) -> bool {
    path.starts_with(workspace) || roots.iter().any(|root| path.starts_with(root))
}

#[cfg(windows)]
fn stdio_cwd(workspace: &Path, roots: &[PathBuf]) -> Result<PathBuf> {
    let cwd = std::env::current_dir()
        .context("failed to read the helper current directory")?
        .canonicalize()
        .context("failed to resolve the helper current directory")?;
    if !is_under_allowed_root(&cwd, workspace, roots) {
        return Err(anyhow!(
            "stdio working directory {} is outside workspace {} and additional roots",
            cwd.display(),
            workspace.display()
        ));
    }
    Ok(plain_path(&cwd))
}

#[cfg(windows)]
fn child_cwd(workspace: &Path, roots: &[PathBuf]) -> PathBuf {
    let cwd = std::env::current_dir().ok();
    child_cwd_from(cwd.as_deref(), workspace, roots)
}

#[cfg(windows)]
fn child_cwd_from(cwd: Option<&Path>, workspace: &Path, roots: &[PathBuf]) -> PathBuf {
    cwd.and_then(|path| path.canonicalize().ok())
        .filter(|path| is_under_allowed_root(path, workspace, roots))
        .map_or_else(|| plain_path(workspace), |path| plain_path(&path))
}

#[cfg(windows)]
fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(windows)]
fn is_reparse(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(windows)]
fn path_overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

#[cfg(windows)]
fn overlaps_any_root(candidate: &Path, workspace: &Path, roots: &[PathBuf]) -> bool {
    path_overlaps(candidate, workspace) || roots.iter().any(|root| path_overlaps(candidate, root))
}

#[cfg(windows)]
fn fallback_temp_base(
    workspace: &Path,
    roots: &[PathBuf],
    candidates: &[PathBuf],
) -> Result<PathBuf> {
    let valid: Vec<PathBuf> = candidates
        .iter()
        .filter_map(|candidate| {
            if !candidate.is_dir() {
                return None;
            }
            let canonical = candidate.canonicalize().ok()?;
            if canonical.starts_with(workspace)
                || roots.iter().any(|root| canonical.starts_with(root))
            {
                return None;
            }
            Some(canonical)
        })
        .collect();
    if let Ok(probe) = token::LowProbe::new() {
        if let Some(low_ok) = valid.iter().find(|path| probe.can_read_path(path)) {
            return Ok(low_ok.clone());
        }
    }
    valid.into_iter().next().ok_or_else(|| {
        anyhow!(
            "no non-overlapping temp base directory found outside workspace {}",
            workspace.display()
        )
    })
}

#[cfg(windows)]
fn prepare_temp(
    workspace: &Path,
    roots: &[PathBuf],
    explicit: Option<&Path>,
    session: Option<&str>,
) -> Result<(PathBuf, TempDir)> {
    if let Some(dir) = explicit {
        let existed = dir.exists();
        if !existed {
            std::fs::create_dir_all(dir).with_context(|| {
                format!("failed to create sandbox temp directory {}", dir.display())
            })?;
        } else {
            let metadata = std::fs::symlink_metadata(dir).with_context(|| {
                format!("failed to inspect sandbox temp directory {}", dir.display())
            })?;
            if is_reparse(&metadata) {
                return Err(anyhow!(
                    "sandbox temp directory {} is a reparse point",
                    dir.display()
                ));
            }
        }
        let canonical = match dir.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) => {
                if !existed {
                    let _ = std::fs::remove_dir_all(dir);
                }
                return Err(error).with_context(|| {
                    format!("failed to resolve sandbox temp directory {}", dir.display())
                });
            }
        };
        if !canonical.is_dir() {
            return Err(anyhow!(
                "sandbox temp path {} is not a directory",
                canonical.display()
            ));
        }
        if overlaps_any_root(&canonical, workspace, roots) {
            if !existed {
                let _ = std::fs::remove_dir_all(&canonical);
            }
            return Err(anyhow!(
                "sandbox temp directory {} overlaps the workspace or root",
                canonical.display()
            ));
        }
        let plain = plain_path(&canonical);
        let guard = TempDir(if existed { None } else { Some(plain.clone()) });
        return Ok((plain, guard));
    }

    let mut candidates = vec![std::env::temp_dir()];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("Temp"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Temp"),
        );
    }
    if let Some(root) = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR")) {
        candidates.push(PathBuf::from(root).join("Temp"));
    }
    candidates.push(PathBuf::from(r"C:\Windows\Temp"));
    let base = fallback_temp_base(workspace, roots, &candidates)?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let session = session
        .map(|session| format!("-{session}"))
        .unwrap_or_default();
    let path = base.join(format!(
        "aox-sandbox{session}-{}-{nonce:x}",
        std::process::id()
    ));
    std::fs::create_dir(&path)
        .with_context(|| format!("failed to create sandbox temp directory {}", path.display()))?;
    let canonical = path.canonicalize().with_context(|| {
        format!(
            "failed to resolve sandbox temp directory {}",
            path.display()
        )
    })?;
    if overlaps_any_root(&canonical, workspace, roots) {
        let _ = std::fs::remove_dir_all(&path);
        return Err(anyhow!(
            "sandbox temp directory {} overlaps the workspace or root",
            canonical.display()
        ));
    }
    let plain = plain_path(&canonical);
    Ok((plain.clone(), TempDir(Some(plain))))
}

#[cfg(windows)]
fn set_temp_environment(path: &Path) {
    std::env::set_var("TEMP", path);
    std::env::set_var("TMP", path);
    std::env::set_var("TMPDIR", path);
}

#[cfg(windows)]
struct TempDir(Option<PathBuf>);

#[cfg(windows)]
impl Drop for TempDir {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn powershell_is_resolved_under_the_system_directory() {
        let application = spawn::powershell_application().unwrap();
        assert!(application.is_file());
        let text = application.to_string_lossy().to_ascii_lowercase();
        assert!(
            text.ends_with(r"\windowspowershell\v1.0\powershell.exe"),
            "{text}"
        );
    }

    fn parse(arguments: &[&str]) -> Result<Args> {
        parse_args_from(arguments.iter().map(|argument| argument.to_string()))
    }

    #[test]
    fn the_runner_accepts_session_and_unconfined_dimensions() {
        let args = parse(&[
            "--workspace",
            "E:/work",
            "--session",
            "0190a5c2-0000-7000-8000-000000000001",
            "--network",
            "unconfined",
            "--read",
            "unrestricted",
            "--mode",
            "workspace-write",
            "--",
            "cmd.exe",
        ])
        .unwrap();
        assert_eq!(
            args.session.as_deref(),
            Some("0190a5c2-0000-7000-8000-000000000001")
        );
        assert_eq!(args.network, NetworkArg::Unconfined);
        assert_eq!(args.read, ReadArg::Unrestricted);
        check_enforceable(&args).unwrap();
    }

    #[test]
    fn the_runner_rejects_unsafe_sessions_and_unenforceable_policies() {
        for session in ["", "../x", "a b", &"x".repeat(65)] {
            let args = [
                "--workspace",
                "E:/work",
                "--session",
                session,
                "--mode",
                "workspace-write",
                "--",
                "cmd.exe",
            ];
            assert!(parse(&args).is_err(), "accepted session {session:?}");
        }
        assert!(parse(&[
            "--workspace",
            "E:/work",
            "--network",
            "proxy",
            "--mode",
            "workspace-write",
            "--",
            "cmd.exe",
        ])
        .is_err());
        let denied = parse(&[
            "--workspace",
            "E:/work",
            "--network",
            "deny",
            "--mode",
            "workspace-write",
            "--",
            "cmd.exe",
        ])
        .unwrap();
        assert!(check_enforceable(&denied).is_err());
        let read = parse(&[
            "--workspace",
            "E:/work",
            "--read",
            "workspace",
            "--mode",
            "workspace-write",
            "--",
            "cmd.exe",
        ])
        .unwrap();
        assert!(check_enforceable(&read).is_err());
    }

    #[test]
    fn sids_are_deterministic_and_distinct() {
        let first = sid::write_sid(Path::new(r"E:\work"));
        let second = sid::write_sid(Path::new(r"E:\work"));
        let other = sid::write_sid(Path::new(r"E:\other"));
        assert_eq!(first, second);
        assert_ne!(first, other);
        assert!(first.starts_with("S-1-4-"));
        assert!(sid::temp_sid(Path::new(r"E:\tmp\a")).ends_with("-1"));
    }

    #[test]
    fn runner_parses_temp_flag_and_accepts_additional_root_cwd() {
        let args = parse(&[
            "--workspace",
            "E:/work",
            "--temp",
            "C:/Temp/sandbox-1",
            "--mode",
            "workspace-write",
            "--",
            "pwsh.exe",
        ])
        .unwrap();
        assert_eq!(args.temp, Some(PathBuf::from("C:/Temp/sandbox-1")));

        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("ws");
        let root = temp.path().join("extra-root");
        let nested = root.join("sub");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&nested).unwrap();

        let ws_canon = workspace.canonicalize().unwrap();
        let root_canon = root.canonicalize().unwrap();
        assert_eq!(
            child_cwd_from(Some(&nested), &ws_canon, &[root_canon]),
            plain_path(&nested.canonicalize().unwrap())
        );
    }

    #[test]
    fn prepare_temp_rejects_overlapping_explicit_temp_and_falls_back_when_omitted() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("ws");
        let ws_sub = workspace.join("target").join("tmp");
        let external = temp.path().join("external");
        std::fs::create_dir_all(&ws_sub).unwrap();
        std::fs::create_dir_all(&external).unwrap();

        let ws_canon = workspace.canonicalize().unwrap();
        assert!(prepare_temp(&ws_canon, &[], Some(&ws_sub), None).is_err());

        let base = fallback_temp_base(&ws_canon, &[], &[ws_sub, external.clone()]).unwrap();
        assert_eq!(base, external.canonicalize().unwrap());

        let explicit_child = external.join("private-temp");
        let (resolved, guard) = prepare_temp(&ws_canon, &[], Some(&explicit_child), None).unwrap();
        assert_eq!(
            resolved,
            plain_path(&explicit_child.canonicalize().unwrap())
        );
        assert!(explicit_child.is_dir());
        drop(guard);
        assert!(!explicit_child.exists());
    }

    #[test]
    fn pwsh_resolution_prefers_program_files_then_path() {
        let temp = tempfile::tempdir().unwrap();
        let prog_files = temp.path().join("ProgramFiles");
        let pf_pwsh_dir = prog_files.join("PowerShell").join("7");
        let path_dir = temp.path().join("PathBin");
        std::fs::create_dir_all(&pf_pwsh_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        let path_pwsh = path_dir.join("pwsh.exe");
        std::fs::write(&path_pwsh, b"stub").unwrap();
        let from_path = spawn::pwsh_application_from(
            Path::new("pwsh.exe"),
            Some(prog_files.as_os_str()),
            None,
            None,
            Some(path_dir.as_os_str()),
        )
        .unwrap();
        assert_eq!(from_path, path_pwsh);

        let pf_pwsh = pf_pwsh_dir.join("pwsh.exe");
        std::fs::write(&pf_pwsh, b"stub").unwrap();
        let from_pf = spawn::pwsh_application_from(
            Path::new("pwsh.exe"),
            Some(prog_files.as_os_str()),
            None,
            None,
            Some(path_dir.as_os_str()),
        )
        .unwrap();
        assert_eq!(from_pf, pf_pwsh);
    }
}
