use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=AOX_BUILD_COMMIT");
    println!("cargo:rerun-if-env-changed=AOX_BUILD_TARGET");
    let commit = std::env::var("AOX_BUILD_COMMIT")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(git_commit)
        .unwrap_or_else(|| "unknown".to_string());
    let target = std::env::var("AOX_BUILD_TARGET")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(rustc_target)
        .unwrap_or_else(|| "unknown".to_string());
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=AOX_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=AOX_BUILD_TARGET={target}");
    println!("cargo:rustc-env=AOX_BUILD_PROFILE={profile}");
}

fn git_commit() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|value| !value.is_empty())
}

fn rustc_target() -> Option<String> {
    let output = Command::new("rustc").arg("-vV").output().ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("host: ").map(str::to_string))
    })?
}
