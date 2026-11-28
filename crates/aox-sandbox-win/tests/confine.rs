use std::process::Command;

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
