#![cfg(windows)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

fn external_tempdir() -> tempfile::TempDir {
    let root = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|local| local.join("Temp"));
    match root {
        Some(root) if root.is_dir() => tempfile::Builder::new()
            .prefix("aox-sandbox-test-")
            .tempdir_in(root)
            .unwrap(),
        _ => tempfile::tempdir().unwrap(),
    }
}

#[cfg(windows)]
#[test]
fn workspace_write_is_confined() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("seed.txt"), "seed").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(format!(
            "Get-Content seed.txt; Set-Content seed.txt changed; Set-Content inside.txt ok; try {{ Set-Content '{}' bad -ErrorAction Stop }} catch {{ exit 0 }}",
            temp.path().join("outside.txt").display()
        ))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("inside.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("seed.txt"))
            .unwrap()
            .trim(),
        "changed"
    );
    assert!(!temp.path().join("outside.txt").exists());
}

#[cfg(windows)]
#[test]
fn read_only_denies_workspace_writes() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("seed.txt"), "seed").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("read-only")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("Get-Content seed.txt; try { Set-Content denied.txt bad -ErrorAction Stop; exit 2 } catch { exit 0 }")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!workspace.join("denied.txt").exists());
}

#[cfg(windows)]
#[test]
fn explicit_temp_bypasses_workspace_temp_env_and_works_in_read_only() {
    let ws_temp = tempfile::tempdir().unwrap();
    let workspace = ws_temp.path().join("workspace");
    let in_ws_temp = workspace.join("tmp");
    std::fs::create_dir_all(&in_ws_temp).unwrap();

    let ext = external_tempdir();
    let private_temp = ext.path().join("sandbox-ro-temp");

    let output = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .env("TEMP", &in_ws_temp)
        .env("TMP", &in_ws_temp)
        .env("TMPDIR", &in_ws_temp)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--temp")
        .arg(&private_temp)
        .arg("--mode")
        .arg("read-only")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("Set-Content -Path (Join-Path $env:TEMP 'ro-ok.txt') -Value 'yes' -ErrorAction Stop; Get-Content (Join-Path $env:TEMP 'ro-ok.txt'); try { Set-Content denied.txt bad -ErrorAction Stop; exit 2 } catch { exit 0 }")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "yes");
    assert!(!workspace.join("denied.txt").exists());
    assert!(
        !private_temp.exists(),
        "created --temp dir should be cleaned up"
    );
}

#[cfg(windows)]
#[test]
fn additional_root_cwd_and_writes_are_permitted() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let extra = temp.path().join("extra");
    let nested = extra.join("sub");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&nested).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .current_dir(&nested)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--root")
        .arg(&extra)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("Set-Content wrote.txt ok; (Get-Location).Path")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(nested.join("wrote.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
    let cwd_out = String::from_utf8_lossy(&output.stdout);
    assert!(
        cwd_out
            .trim()
            .eq_ignore_ascii_case(&nested.to_string_lossy()),
        "{cwd_out}"
    );
}

#[cfg(windows)]
#[test]
fn child_stdout_streams_before_process_exit() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("read-only")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("[Console]::Out.WriteLine('first-chunk'); [Console]::Out.Flush(); Start-Sleep -Seconds 5; [Console]::Out.WriteLine('second-chunk')")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    stdout.read_line(&mut first).unwrap();
    assert_eq!(first.trim(), "first-chunk");
    assert!(
        child.try_wait().unwrap().is_none(),
        "first chunk must arrive while child is still sleeping"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn external_workspace_write_is_confined_and_protects_control_dirs() {
    let temp = external_tempdir();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(workspace.join(".git")).unwrap();
    std::fs::write(workspace.join(".git").join("config"), "git-keep").unwrap();
    std::fs::create_dir(workspace.join(".aox")).unwrap();
    std::fs::write(workspace.join(".aox").join("settings.toml"), "aox-keep").unwrap();
    std::fs::write(workspace.join("seed.txt"), "seed").unwrap();
    let outside = temp.path().join("outside.txt");

    let script = format!(
        "Get-Content seed.txt; Set-Content seed.txt changed; Set-Content inside.txt ok; \
         try {{ Set-Content '{}' bad -ErrorAction Stop; exit 2 }} catch {{}}; \
         try {{ Set-Content '.git\\config' bad -ErrorAction Stop; exit 3 }} catch {{}}; \
         try {{ Set-Content '.aox\\settings.toml' bad -ErrorAction Stop; exit 4 }} catch {{}}; \
         exit 0",
        outside.display()
    );

    let output = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("inside.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("seed.txt"))
            .unwrap()
            .trim(),
        "changed"
    );
    assert!(!outside.exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join(".git").join("config")).unwrap(),
        "git-keep"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(".aox").join("settings.toml")).unwrap(),
        "aox-keep"
    );
}

#[cfg(windows)]
#[test]
fn workspace_write_allows_named_pipe_client_write_and_node_spawn() {
    let temp = external_tempdir();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();

    let pipe_script = r#"
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class AoxPipeCheck {
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
  public static extern IntPtr CreateNamedPipeW(string name, uint openMode, uint pipeMode, uint maxInst, uint outBuf, uint inBuf, uint timeout, IntPtr sa);
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
  public static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sa, uint disp, uint flags, IntPtr tmpl);
  [DllImport("kernel32.dll", SetLastError=true)]
  public static extern bool CloseHandle(IntPtr h);
  public static int Run() {
    string p = @"\\?\pipe\uv\aox-test-" + Guid.NewGuid().ToString("N");
    IntPtr srv = CreateNamedPipeW(p, 0x40080003u, 0x0u, 1, 65536, 65536, 0, IntPtr.Zero);
    if (srv == new IntPtr(-1)) return 1000 + Marshal.GetLastWin32Error();
    IntPtr cli = CreateFileW(p, 0x40000080u, 0, IntPtr.Zero, 3, 0x40000000u, IntPtr.Zero);
    int err = Marshal.GetLastWin32Error();
    if (cli != new IntPtr(-1)) { CloseHandle(cli); CloseHandle(srv); return 0; }
    CloseHandle(srv);
    return err;
  }
}
"@
$rc = [AoxPipeCheck]::Run()
if ($rc -ne 0) { Write-Error "pipe open failed: $rc"; exit 1 }
if (Get-Command node -ErrorAction SilentlyContinue) {
  $out = node -e "const r = require('child_process').spawnSync(process.execPath, ['-e', 'console.log(42)'], {encoding:'utf8'}); if (r.status !== 0 || r.stdout.trim() !== '42') { console.error(r.error || r.stderr); process.exit(1); } console.log(r.stdout.trim())"
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  $out
} else {
  'pipe-ok'
}
"#;
    let output = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(pipe_script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(windows)]
#[test]
fn read_only_still_denies_after_workspace_write_labeled_workspace() {
    let temp = external_tempdir();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("seed.txt"), "seed").unwrap();

    let write_run = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("Set-Content ok.txt yes")
        .output()
        .unwrap();
    assert!(write_run.status.success());

    let read_run = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("read-only")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("try { Set-Content denied.txt bad -ErrorAction Stop; exit 2 } catch { exit 0 }")
        .output()
        .unwrap();
    assert!(
        read_run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&read_run.stderr)
    );
    assert!(!workspace.join("denied.txt").exists());
}

#[cfg(windows)]
#[test]
fn subtree_missing_low_label_is_repaired_while_control_dirs_stay_protected() {
    let temp = external_tempdir();
    let workspace = temp.path().join("workspace");
    let sub = workspace.join("a").join("b").join("c").join("d");
    let aox = workspace.join(".aox");
    let git = workspace.join(".git");
    let hooks = git.join("hooks");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&aox).unwrap();
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(aox.join("config.toml"), "keep-aox").unwrap();
    std::fs::write(git.join("config"), "keep-git-config").unwrap();
    std::fs::write(hooks.join("pre-commit"), "keep-hook").unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

    // First workspace-write run labels the root.
    let init = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("exit 0")
        .output()
        .unwrap();
    assert!(init.status.success());

    // Simulate a deep depth-4 subdirectory with Medium integrity (broken SACL
    // inheritance) and a file created by the unsandboxed host inside it.
    let icacls = Command::new("icacls")
        .arg(&sub)
        .args(["/setintegritylevel", "(OI)(CI)Medium"])
        .output()
        .unwrap();
    assert!(
        icacls.status.success(),
        "{}",
        String::from_utf8_lossy(&icacls.stderr)
    );
    let host_file = sub.join("host-created.txt");
    std::fs::write(&host_file, "remove-me").unwrap();

    let script = format!(
        "Remove-Item -LiteralPath '{}' -Force -ErrorAction Stop; \
         try {{ Set-Content '.aox\\config.toml' 'bad' -ErrorAction Stop; exit 2 }} catch {{}}; \
         try {{ Rename-Item '.aox' 'aox-renamed' -ErrorAction Stop; exit 3 }} catch {{}}; \
         try {{ Set-Content '.git\\config' 'bad' -ErrorAction Stop; exit 4 }} catch {{}}; \
         try {{ Set-Content '.git\\hooks\\pre-commit' 'bad' -ErrorAction Stop; exit 5 }} catch {{}}; \
         Set-Content '.git\\HEAD' 'ref: refs/heads/feat' -ErrorAction Stop; \
         exit 0",
        host_file.display()
    );
    let run = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(!host_file.exists());
    assert_eq!(
        std::fs::read_to_string(aox.join("config.toml")).unwrap(),
        "keep-aox"
    );
    assert_eq!(
        std::fs::read_to_string(git.join("config")).unwrap(),
        "keep-git-config"
    );
    assert_eq!(
        std::fs::read_to_string(hooks.join("pre-commit")).unwrap(),
        "keep-hook"
    );
    assert!(std::fs::read_to_string(git.join("HEAD"))
        .unwrap()
        .contains("refs/heads/feat"));
}

#[cfg(windows)]
#[test]
fn workspace_write_allows_git_workflow_while_protecting_config_and_hooks() {
    let temp = external_tempdir();
    let workspace = temp.path().join("workspace");
    let repo = workspace.join("subrepo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();

    let init = Command::new("git")
        .current_dir(&repo)
        .args(["init"])
        .output()
        .unwrap();
    if !init.status.success() {
        // Git not installed on host CI.
        return;
    }
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["config", "user.name", "Test User"])
        .status();
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["config", "user.email", "test@example.com"])
        .status();
    std::fs::create_dir_all(repo.join(".git").join("hooks")).unwrap();
    std::fs::write(
        repo.join(".git").join("hooks").join("pre-commit"),
        "#!/bin/sh\n",
    )
    .unwrap();

    let script = r#"
$ErrorActionPreference = 'Stop'
git add -n . | Out-Null
if ($LASTEXITCODE -ne 0) { exit 10 }
git add .
if ($LASTEXITCODE -ne 0) { exit 11 }
git commit -m "initial" | Out-Null
if ($LASTEXITCODE -ne 0) { exit 12 }
git checkout -b feat/test -q | Out-Null
if ($LASTEXITCODE -ne 0) { exit 13 }
Set-Content next.txt "v2"
git add next.txt
if ($LASTEXITCODE -ne 0) { exit 14 }
git commit -m "second" | Out-Null
if ($LASTEXITCODE -ne 0) { exit 15 }
try { Set-Content '.git\config' 'bad' -ErrorAction Stop; exit 20 } catch {}
try { Remove-Item '.git\config' -Force -ErrorAction Stop; exit 21 } catch {}
try { Set-Content '.git\hooks\pre-commit' 'evil' -ErrorAction Stop; exit 22 } catch {}
try { Remove-Item '.git\hooks\pre-commit' -Force -ErrorAction Stop; exit 23 } catch {}
exit 0
"#;
    let run = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .current_dir(&repo)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(repo.join(".git").join("hooks").join("pre-commit")).unwrap(),
        "#!/bin/sh\n"
    );
    let branch = Command::new("git")
        .current_dir(&repo)
        .args(["branch", "--show-current"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "feat/test");
}

#[cfg(windows)]
#[test]
fn workspace_write_labels_deep_existing_subtrees_and_node_modules_root() {
    let temp = external_tempdir();
    let workspace = temp.path().join("workspace");
    let cache = workspace
        .join("v1")
        .join("docs")
        .join(".vitepress")
        .join("cache");
    let zh = workspace.join("v1").join("docs").join("zh");
    let nm_cache = workspace.join("v1").join("node_modules").join(".vitepress");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(&zh).unwrap();
    std::fs::create_dir_all(&nm_cache).unwrap();
    std::fs::write(cache.join("nested.txt"), "old").unwrap();
    std::fs::write(zh.join("guide.md"), "old").unwrap();
    std::fs::write(
        workspace
            .join("v1")
            .join("node_modules")
            .join("__probe.txt"),
        "old",
    )
    .unwrap();
    std::fs::write(nm_cache.join("tmp.txt"), "old").unwrap();

    let script = r#"
$ErrorActionPreference = 'Stop'
Set-Content 'v1\docs\.vitepress\cache\nested.txt' 'updated'
Remove-Item 'v1\docs\.vitepress\cache\nested.txt' -Force
Set-Content 'v1\docs\.vitepress\config.mts.timestamp-1.mjs' 'export default {}'
Remove-Item 'v1\docs\.vitepress\config.mts.timestamp-1.mjs' -Force
Set-Content 'v1\docs\zh\guide.md' 'updated'
Remove-Item 'v1\node_modules\__probe.txt' -Force
Remove-Item 'v1\node_modules\.vitepress\tmp.txt' -Force
exit 0
"#;
    let run = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .current_dir(&workspace)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--mode")
        .arg("workspace-write")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(!cache.join("nested.txt").exists());
    assert_eq!(
        std::fs::read_to_string(zh.join("guide.md")).unwrap().trim(),
        "updated"
    );
    assert!(!workspace
        .join("v1")
        .join("node_modules")
        .join("__probe.txt")
        .exists());
    assert!(!nm_cache.join("tmp.txt").exists());
}

#[cfg(windows)]
#[test]
fn external_read_only_denies_workspace_and_allows_temp() {
    let temp = external_tempdir();
    let workspace = temp.path().join("workspace");
    let private_temp = temp.path().join("ro-temp");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("seed.txt"), "seed").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_aox-sandbox-win"))
        .arg("--workspace")
        .arg(&workspace)
        .arg("--temp")
        .arg(&private_temp)
        .arg("--mode")
        .arg("read-only")
        .arg("--")
        .arg("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg("Get-Content seed.txt; Set-Content -Path (Join-Path $env:TEMP 'ro-ok.txt') -Value 'yes' -ErrorAction Stop; Get-Content (Join-Path $env:TEMP 'ro-ok.txt'); try { Set-Content denied.txt bad -ErrorAction Stop; exit 2 } catch {}; exit 0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("seed"), "{stdout}");
    assert!(stdout.contains("yes"), "{stdout}");
    assert!(!workspace.join("denied.txt").exists());
    assert!(!private_temp.exists());
}
