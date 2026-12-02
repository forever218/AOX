//! Dependency gate for the deferred GUI: it may consume only the shared
//! kernel and core API, never the TUI or a renderer toolkit.

#[test]
fn gui_depends_only_on_the_shared_contract() {
    let manifest = include_str!("../Cargo.toml");
    let mut in_dependencies = false;
    let mut dependencies = Vec::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_dependencies = trimmed == "[dependencies]";
            continue;
        }
        if !in_dependencies || trimmed.is_empty() {
            continue;
        }
        if let Some((name, _)) = trimmed.split_once('=') {
            dependencies.push(name.trim().trim_end_matches(".workspace").to_string());
        }
    }
    dependencies.sort();
    assert_eq!(dependencies, ["aox-api", "aox-ui"]);

    let source = include_str!("../src/lib.rs");
    for banned in [
        "use aox_tui",
        "aox_tui::",
        "use ratatui",
        "ratatui::",
        "use crossterm",
        "crossterm::",
        "use eframe",
        "eframe::",
        "use egui",
        "egui::",
    ] {
        assert!(!source.contains(banned), "GUI source imports {banned}");
    }
}

#[test]
fn the_single_interactive_frontend_policy_is_in_the_kernel() {
    let contract = include_str!("../../aox-ui/src/frontend.rs");
    assert!(contract.contains("FrontendRole::Observer"));
    assert!(contract.contains("FrontendError::Locked"));
    assert!(contract.contains("require_interactive"));
}
