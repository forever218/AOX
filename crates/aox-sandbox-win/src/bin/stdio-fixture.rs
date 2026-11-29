//! Test-only stdio child for the restricted-token helper.
#![forbid(unsafe_code)]

use std::io::{BufRead, Write};

fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() >= 3 && args[1] == "--delayed-write" {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let _ = std::fs::write(&args[2], "alive");
        return;
    }
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line == "exit" {
            std::process::exit(7);
        }
        if let Some(name) = line.strip_prefix("echo ") {
            let _ = writeln!(stdout, "echo: {name}");
        } else if line == "cwd" {
            let _ = writeln!(
                stdout,
                "cwd: {}",
                std::env::current_dir().unwrap().display()
            );
        } else if line == "temp" {
            let _ = writeln!(
                stdout,
                "temp: {}",
                std::env::var("TEMP").unwrap_or_else(|_| "<unset>".to_string())
            );
        } else if let Some(name) = line.strip_prefix("env ") {
            let _ = writeln!(
                stdout,
                "env: {}",
                std::env::var(name).unwrap_or_else(|_| "<unset>".to_string())
            );
        } else if let Some(rest) = line.strip_prefix("write ") {
            let Some((path, text)) = rest.split_once(' ') else {
                let _ = writeln!(stdout, "write: invalid");
                continue;
            };
            match std::fs::write(path, text) {
                Ok(()) => {
                    let _ = writeln!(stdout, "write: ok");
                }
                Err(error) => {
                    let _ = writeln!(stdout, "write: error {error}");
                }
            }
        } else if let Some(path) = line.strip_prefix("delete ") {
            let target = std::path::Path::new(path);
            let result = if target.is_dir() {
                std::fs::remove_dir_all(target)
            } else {
                std::fs::remove_file(target)
            };
            match result {
                Ok(()) => {
                    let _ = writeln!(stdout, "delete: ok");
                }
                Err(error) => {
                    let _ = writeln!(stdout, "delete: error {error}");
                }
            }
        } else if let Some(rest) = line.strip_prefix("rename ") {
            let Some((from, to)) = rest.split_once(' ') else {
                let _ = writeln!(stdout, "rename: invalid");
                continue;
            };
            match std::fs::rename(from, to) {
                Ok(()) => {
                    let _ = writeln!(stdout, "rename: ok");
                }
                Err(error) => {
                    let _ = writeln!(stdout, "rename: error {error}");
                }
            }
        } else if let Some(millis) = line.strip_prefix("sleep ") {
            let millis = millis.parse::<u64>().unwrap_or(0);
            std::thread::sleep(std::time::Duration::from_millis(millis));
            let _ = writeln!(stdout, "slept: {millis}");
        } else if let Some(path) = line.strip_prefix("spawn ") {
            let exe = std::env::current_exe().unwrap();
            match std::process::Command::new(exe)
                .arg("--delayed-write")
                .arg(path)
                .spawn()
            {
                Ok(child) => {
                    let _ = writeln!(stdout, "spawned: {}", child.id());
                }
                Err(error) => {
                    let _ = writeln!(stdout, "spawn: error {error}");
                }
            }
        }
        let _ = stdout.flush();
    }
}
