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
