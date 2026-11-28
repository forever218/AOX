use std::fs;
use std::path::Path;

use aox_memory::load_project_instructions;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

#[test]
fn loads_agents_from_ancestors_and_project_rules_in_order() {
    let temp = tempfile::TempDir::new().unwrap();
    fs::create_dir_all(temp.path().join(".git")).unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    write(&temp.path().join("AGENTS.md"), "parent rule");
    write(&workspace.join("AGENTS.md"), "workspace rule");
    write(&workspace.join(".aox/rules/style.md"), "style rule");
    let loaded = load_project_instructions(&workspace).unwrap();
    let paths = loaded
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    let parent = temp.path().join("AGENTS.md").canonicalize().unwrap();
    let agents = workspace.join("AGENTS.md").canonicalize().unwrap();
    let rule = workspace
        .join(".aox/rules/style.md")
        .canonicalize()
        .unwrap();
    let parent_index = paths.iter().position(|path| *path == parent).unwrap();
    let agents_index = paths.iter().position(|path| *path == agents).unwrap();
    let rule_index = paths.iter().position(|path| *path == rule).unwrap();
    assert!(parent_index < agents_index);
    assert!(agents_index < rule_index);
    assert!(loaded.text.contains("parent rule"));
    assert!(loaded.text.contains("workspace rule"));
    assert!(loaded.text.contains("style rule"));
}

#[test]
fn include_directives_are_expanded_once_with_cycle_detection() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    write(
        &workspace.join("AGENTS.md"),
        "root\n@extra.md\n@extra.md\n@cycle.md\n",
    );
    write(&workspace.join("extra.md"), "extra rule");
    write(&workspace.join("cycle.md"), "cycle\n@AGENTS.md\n");
    let loaded = load_project_instructions(&workspace).unwrap();
    let extra = workspace.join("extra.md").canonicalize().unwrap();
    let count = loaded
        .files
        .iter()
        .filter(|file| file.path == extra)
        .count();
    assert_eq!(count, 1);
    assert!(loaded.text.contains("extra rule"));
    assert!(!loaded.text.contains("@AGENTS.md"));
}

#[test]
fn include_depth_stops_after_four_nested_hops() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    write(&workspace.join("AGENTS.md"), "root\n@one.md\n");
    write(&workspace.join("one.md"), "one\n@two.md\n");
    write(&workspace.join("two.md"), "two\n@three.md\n");
    write(&workspace.join("three.md"), "three\n@four.md\n");
    write(&workspace.join("four.md"), "four\n@five.md\n");
    write(&workspace.join("five.md"), "five\n");
    let loaded = load_project_instructions(&workspace).unwrap();
    assert!(loaded.text.contains("four"));
    assert!(!loaded.text.contains("five"));
}

#[test]
fn include_directives_skip_fences_comments_and_absolute_paths() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    write(
        &workspace.join("AGENTS.md"),
        "root\n```\n@fenced.md\n```\n<!--\n@commented.md\n-->\n@real.md\n@C:/outside.md\n@/outside.md\n",
    );
    write(&workspace.join("fenced.md"), "fenced rule");
    write(&workspace.join("commented.md"), "commented rule");
    write(&workspace.join("real.md"), "real rule");
    let loaded = load_project_instructions(&workspace).unwrap();
    assert!(loaded.text.contains("real rule"));
    assert!(!loaded.text.contains("fenced rule"));
    assert!(!loaded.text.contains("commented rule"));
    let names: Vec<_> = loaded
        .files
        .iter()
        .filter_map(|file| file.path.file_name().map(|name| name.to_string_lossy()))
        .collect();
    assert!(names.iter().any(|name| name == "real.md"));
    assert!(!names.iter().any(|name| name == "fenced.md"));
    assert!(!names.iter().any(|name| name == "commented.md"));
}

#[test]
fn missing_directories_load_as_empty() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let loaded = load_project_instructions(&workspace).unwrap();
    assert!(!loaded.text.contains("workspace rule"));
}
