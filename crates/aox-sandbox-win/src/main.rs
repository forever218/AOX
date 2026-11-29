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
use windows::Win32::Security::WinWorldSid;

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
struct Args {
    workspace: PathBuf,
    roots: Vec<PathBuf>,
    mode: Mode,
    stdio: bool,
    argv: Vec<String>,
}

#[cfg(windows)]
fn run() -> Result<i32> {
    let args = parse_args()?;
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
        stdio_cwd(&workspace)?
    } else {
        child_cwd(&workspace)
    };
    let world = sid::well_known(WinWorldSid)?;
    let mut owned = vec![world];
    let result = (|| -> Result<i32> {
        let mut _temp_guard = None;
        let (write_sids, default_sid) = if args.stdio || args.mode == Mode::WorkspaceWrite {
            let temp = create_temp(&workspace)?;
            let temp_sid = sid::from_string(&sid::temp_sid(&temp))?;
            let mut sids = vec![temp_sid];
            if args.mode == Mode::WorkspaceWrite {
                let workspace_sid = sid::from_string(&sid::write_sid(&workspace))?;
                owned.push(workspace_sid);
                acl::grant_write(&workspace, workspace_sid, world)?;
                let control = workspace.join(".aox");
                if !control.exists() {
                    std::fs::create_dir(&control).with_context(|| {
                        format!(
                            "failed to create protected control directory {}",
                            control.display()
                        )
                    })?;
                }
                for path in [control, workspace.join(".git")] {
                    if !path.exists() {
                        continue;
                    }
                    let metadata = std::fs::symlink_metadata(&path).with_context(|| {
                        format!("failed to inspect protected path {}", path.display())
                    })?;
                    if is_reparse(&metadata) {
                        return Err(anyhow!(
                            "protected path {} is a reparse point",
                            path.display()
                        ));
                    }
                    acl::deny_write(&path, workspace_sid)?;
                }
                sids.insert(0, workspace_sid);
                for root in &roots {
                    let root_sid = sid::from_string(&sid::write_sid(root))?;
                    owned.push(root_sid);
                    acl::grant_write(root, root_sid, world)?;
                    for path in [root.join(".aox"), root.join(".git")] {
                        if !path.exists() {
                            continue;
                        }
                        let metadata = std::fs::symlink_metadata(&path).with_context(|| {
                            format!("failed to inspect protected path {}", path.display())
                        })?;
                        if is_reparse(&metadata) {
                            return Err(anyhow!(
                                "protected path {} is a reparse point",
                                path.display()
                            ));
                        }
                        acl::deny_write(&path, root_sid)?;
                    }
                    sids.insert(0, root_sid);
                }
            }
            owned.push(temp_sid);
            acl::grant_write(&temp, temp_sid, world)?;
            set_temp_environment(&temp);
            _temp_guard = Some(TempDir(temp));
            (sids, temp_sid)
        } else {
            (Vec::new(), world)
        };
        let restricted = token::Token::create(&write_sids, world, default_sid, &workspace)?;
        if args.stdio {
            spawn::run_stdio(restricted.raw(), &args.argv, &cwd)
        } else {
            spawn::run(restricted.raw(), &args.argv, &cwd)
        }
    })();
    for sid in owned {
        sid::free(sid);
    }
    result
}

#[cfg(windows)]
fn parse_args() -> Result<Args> {
    let mut workspace = None;
    let mut roots = Vec::new();
    let mut mode = None;
    let mut stdio = false;
    let mut argv = Vec::new();
    let mut iter = std::env::args().skip(1);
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
            "--workspace" => {
                workspace = Some(PathBuf::from(
                    iter.next().context("--workspace requires a path")?,
                ));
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
        mode: mode.context("--mode is required")?,
        stdio,
        argv,
    })
}

#[cfg(windows)]
fn stdio_cwd(workspace: &Path) -> Result<PathBuf> {
    let cwd = std::env::current_dir()
        .context("failed to read the helper current directory")?
        .canonicalize()
        .context("failed to resolve the helper current directory")?;
    if !cwd.starts_with(workspace) {
        return Err(anyhow!(
            "stdio working directory {} is outside workspace {}",
            cwd.display(),
            workspace.display()
        ));
    }
    Ok(plain_path(&cwd))
}

#[cfg(windows)]
fn child_cwd(workspace: &Path) -> PathBuf {
    std::env::current_dir()
        .ok()
        .and_then(|path| path.canonicalize().ok())
        .filter(|path| path.starts_with(workspace))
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
fn create_temp(workspace: &Path) -> Result<PathBuf> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let path = std::env::temp_dir().join(format!("aox-sandbox-{}-{nonce:x}", std::process::id()));
    std::fs::create_dir(&path)
        .with_context(|| format!("failed to create sandbox temp directory {}", path.display()))?;
    let canonical = path.canonicalize().with_context(|| {
        format!(
            "failed to resolve sandbox temp directory {}",
            path.display()
        )
    })?;
    if canonical.starts_with(workspace) || workspace.starts_with(&canonical) {
        let _ = std::fs::remove_dir_all(&path);
        return Err(anyhow!(
            "sandbox temp directory {} overlaps the workspace {}",
            canonical.display(),
            workspace.display()
        ));
    }
    Ok(path)
}

#[cfg(windows)]
fn set_temp_environment(path: &Path) {
    std::env::set_var("TEMP", path);
    std::env::set_var("TMP", path);
    std::env::set_var("TMPDIR", path);
}

#[cfg(windows)]
struct TempDir(PathBuf);

#[cfg(windows)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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
}
