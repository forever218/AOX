#![cfg(windows)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn helper() -> &'static str {
    env!("CARGO_BIN_EXE_aox-sandbox-win")
}

fn fixture() -> &'static str {
    env!("CARGO_BIN_EXE_aox-sandbox-stdio-fixture")
}

fn low_integrity_tempdir() -> tempfile::TempDir {
    let root = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .map(|profile| profile.join("AppData").join("Local").join("Temp"));
    match root {
        Some(root) if root.is_dir() => tempfile::Builder::new()
            .prefix("aox-sandbox-")
            .tempdir_in(root)
            .unwrap(),
        _ => tempfile::tempdir().unwrap(),
    }
}

fn command(workspace: &Path, mode: &str, argv: &[&str], cwd: &Path) -> Command {
    let mut command = Command::new(helper());
    command
        .arg("--stdio")
        .arg("--workspace")
        .arg(workspace)
        .arg("--mode")
        .arg(mode)
        .arg("--");
    command.args(argv).current_dir(cwd);
    command
}

#[test]
fn stdio_roundtrip_propagates_exit_and_pure_stdout() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut child = command(&workspace, "read-only", &[fixture(), "fixture"], &workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let stderr = child.stderr.take().unwrap();
    writeln!(stdin, "echo helper").unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "echo: helper");
    writeln!(stdin, "exit").unwrap();
    stdin.flush().unwrap();
    drop(stdin);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(7));
    let stderr = std::io::read_to_string(stderr).unwrap();
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn read_only_allows_private_temp_but_denies_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut child = command(&workspace, "read-only", &[fixture(), "fixture"], &workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    writeln!(stdin, "temp").unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let private = Path::new(line.trim_end().strip_prefix("temp: ").unwrap()).join("ok.txt");
    writeln!(stdin, "write {} allowed", private.display()).unwrap();
    stdin.flush().unwrap();
    line.clear();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "write: ok");
    let blocked = workspace.join("blocked.txt");
    writeln!(stdin, "write {} blocked", blocked.display()).unwrap();
    stdin.flush().unwrap();
    line.clear();
    stdout.read_line(&mut line).unwrap();
    assert!(line.trim_end().starts_with("write: error"), "{line}");
    assert!(!blocked.exists());
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn invalid_stdio_requests_fail_closed() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    for (argv, cwd) in [
        (vec![fixture(), "fixture"], outside.as_path()),
        (vec!["relative.exe", "fixture"], workspace.as_path()),
    ] {
        let output = command(&workspace, "read-only", &argv, cwd)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(127));
        assert!(
            String::from_utf8_lossy(&output.stderr).starts_with("aox-sandbox-win:"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn job_object_kills_grandchildren() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let marker = workspace.join("grandchild.txt");
    let mut child = command(
        &workspace,
        "workspace-write",
        &[fixture(), "fixture"],
        &workspace,
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    writeln!(stdin, "spawn {}", marker.display()).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(line.trim_end().starts_with("spawned: "), "{line}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
    std::thread::sleep(std::time::Duration::from_millis(1_200));
    assert!(!marker.exists(), "grandchild escaped the job object");
}

#[test]
fn workspace_write_creates_and_protects_aox_and_a_git_file() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join(".git"), "gitdir: elsewhere").unwrap();
    let mut child = command(
        &workspace,
        "workspace-write",
        &[fixture(), "fixture"],
        &workspace,
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for (path, expected) in [
        (workspace.join("inside.txt"), true),
        (workspace.join(".aox").join("agent.txt"), false),
        (workspace.join(".git"), false),
    ] {
        writeln!(stdin, "write {} text", path.display()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end().starts_with("write: ok"), expected, "{line}");
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert!(workspace.join(".aox").is_dir());
}

#[test]
fn workspace_write_protects_control_directories() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(workspace.join(".aox")).unwrap();
    std::fs::write(workspace.join(".aox").join("settings.toml"), "x").unwrap();
    std::fs::create_dir(workspace.join(".git")).unwrap();
    std::fs::write(workspace.join(".git").join("config"), "x").unwrap();
    let mut child = command(
        &workspace,
        "workspace-write",
        &[fixture(), "fixture"],
        &workspace,
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for (path, expected) in [
        (workspace.join("inside.txt"), true),
        (workspace.join(".aox").join("agent.txt"), false),
        (workspace.join(".aox").join("settings.toml"), false),
        (workspace.join(".git").join("config"), false),
    ] {
        writeln!(stdin, "write {} text", path.display()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end().starts_with("write: ok"), expected, "{line}");
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn workspace_write_denies_deleting_protected_paths() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".aox").join("sessions")).unwrap();
    std::fs::write(
        workspace.join(".aox").join("sessions").join("log.jsonl"),
        "x",
    )
    .unwrap();
    std::fs::create_dir(workspace.join(".git")).unwrap();
    std::fs::write(workspace.join(".git").join("config"), "x").unwrap();
    std::fs::write(workspace.join("inside.txt"), "x").unwrap();
    // Close the user's own delete right on the protected paths so the test
    // exercises the sandbox write SID, not the user's ambient rights.
    for path in [workspace.join(".aox"), workspace.join(".git")] {
        let status = Command::new("icacls")
            .arg(&path)
            .arg("/deny")
            .arg("*S-1-1-0:(OI)(CI)(D,DC)")
            .status()
            .unwrap();
        assert!(status.success());
    }
    let mut child = command(
        &workspace,
        "workspace-write",
        &[fixture(), "fixture"],
        &workspace,
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for (line, prefix, expected) in [
        (
            format!("delete {}", workspace.join("inside.txt").display()),
            "delete: ok",
            true,
        ),
        (
            format!(
                "delete {}",
                workspace
                    .join(".aox")
                    .join("sessions")
                    .join("log.jsonl")
                    .display()
            ),
            "delete: ok",
            false,
        ),
        (
            format!("delete {}", workspace.join(".aox").display()),
            "delete: ok",
            false,
        ),
        (
            format!("delete {}", workspace.join(".git").join("config").display()),
            "delete: ok",
            false,
        ),
        (
            format!(
                "rename {} {}",
                workspace.join(".git").join("config").display(),
                workspace.join(".git").join("config2").display()
            ),
            "rename: ok",
            false,
        ),
    ] {
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let mut output = String::new();
        stdout.read_line(&mut output).unwrap();
        assert_eq!(output.trim_end().starts_with(prefix), expected, "{output}");
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
    for path in [workspace.join(".aox"), workspace.join(".git")] {
        let _ = Command::new("icacls")
            .arg(&path)
            .arg("/remove:d")
            .arg("*S-1-1-0")
            .status();
    }
    assert!(!workspace.join("inside.txt").exists());
    assert!(workspace
        .join(".aox")
        .join("sessions")
        .join("log.jsonl")
        .exists());
    assert!(workspace.join(".aox").is_dir());
    assert!(workspace.join(".git").join("config").exists());
}

#[test]
fn workspace_write_denies_deleting_outside_files() {
    let temp = low_integrity_tempdir();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "x").unwrap();
    let status = Command::new("icacls")
        .arg(&outside)
        .arg("/grant")
        .arg("*S-1-1-0:(OI)(CI)F")
        .status()
        .unwrap();
    assert!(status.success());

    let mut child = command(
        &workspace,
        "workspace-write",
        &[fixture(), "fixture"],
        &workspace,
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    writeln!(stdin, "delete {}", outside.join("keep.txt").display()).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(line.trim_end().starts_with("delete: error"), "{line}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert!(outside.join("keep.txt").exists());
}

#[test]
fn read_only_denies_deleting_outside_files() {
    let temp = low_integrity_tempdir();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), "x").unwrap();
    let status = Command::new("icacls")
        .arg(&outside)
        .arg("/grant")
        .arg("*S-1-1-0:(OI)(CI)F")
        .status()
        .unwrap();
    assert!(status.success());

    let mut child = command(&workspace, "read-only", &[fixture(), "fixture"], &workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    writeln!(stdin, "delete {}", outside.join("keep.txt").display()).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(line.trim_end().starts_with("delete: error"), "{line}");
    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert!(outside.join("keep.txt").exists());
}

#[test]
fn workspace_write_denies_cross_root_deletes() {
    let temp = low_integrity_tempdir();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    std::fs::write(second.join("keep.txt"), "x").unwrap();
    let mut child = command(&first, "workspace-write", &[fixture(), "fixture"], &first)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for (line, prefix) in [
        (
            format!("delete {}", second.join("keep.txt").display()),
            "delete: error",
        ),
        (
            format!(
                "rename {} {}",
                second.join("keep.txt").display(),
                second.join("moved.txt").display()
            ),
            "rename: error",
        ),
    ] {
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let mut output = String::new();
        stdout.read_line(&mut output).unwrap();
        assert!(output.trim_end().starts_with(prefix), "{output}");
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert!(second.join("keep.txt").exists());
    assert!(!second.join("moved.txt").exists());
}
