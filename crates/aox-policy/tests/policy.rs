use std::path::Path;

use aox_policy::{
    content_matches, session_rule, ApprovalPolicy, ApprovalService, AutoAnswerer, PathPolicy,
    PermissionRule, PermissionRuleSource, Policy, PolicyEngine, PolicyRequest, RuleParseError,
    RuleSet, SafetyVerdict, ShellPolicy,
};
use aox_types::{ApprovalOutcome, ApprovalRequest, PermissionBehavior, PermissionMode, ToolCallId};
use serde_json::json;
use tempfile::TempDir;

fn rule(source: PermissionRuleSource, behavior: PermissionBehavior, text: &str) -> PermissionRule {
    PermissionRule::parse(source, behavior, text).unwrap()
}

#[test]
fn content_matching_prefix_and_wildcard() {
    assert!(content_matches("git status:*", "git status --short"));
    assert!(content_matches("git status:*", "git status"));
    assert!(!content_matches("git status:*", "git status && rm -rf x"));
    assert!(content_matches("src/*.rs", "src/main.rs"));
    assert!(content_matches("*.log", "a.log"));
}

#[test]
fn mcp_server_rules_match_qualified_tools() {
    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Deny,
        "mcp__github",
    ));
    assert_eq!(rules.matching("mcp__github__create_issue", None).len(), 1);
    assert!(rules.matching("mcp__github_extra__tool", None).is_empty());
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Ask,
        "mcp__web__*",
    ));
    assert_eq!(rules.matching("mcp__web__search", None).len(), 1);
    assert!(rules.matching("mcp__websearch__tool", None).is_empty());
}

#[test]
fn file_deny_rules_match_equivalent_path_spellings() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    std::fs::write(workspace.join("secret.txt"), "x").unwrap();
    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::Project,
        PermissionBehavior::Deny,
        "read_file(secret.txt)",
    ));
    let engine = PolicyEngine::new(PermissionMode::Default, rules, workspace);
    let absolute = workspace.join("secret.txt");
    let spellings = [
        "secret.txt".to_string(),
        "./secret.txt".to_string(),
        absolute.to_string_lossy().to_string(),
        format!("{}/./secret.txt", workspace.display()),
    ];
    for spelling in spellings {
        let request = PolicyRequest::new(
            "read_file",
            json!({"file_path": spelling}),
            workspace.to_string_lossy(),
        )
        .with_content(spelling.clone());
        assert_eq!(
            engine.check(&request).behavior(),
            PermissionBehavior::Deny,
            "spelling {spelling} bypassed the deny"
        );
    }
}

#[test]
fn shell_deny_rules_match_env_whitespace_and_compound_forms() {
    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::Project,
        PermissionBehavior::Deny,
        "shell(git push:*)",
    ));
    let engine = PolicyEngine::new(PermissionMode::BypassPermissions, rules, ".");
    for command in [
        "git push",
        "FOO=1 git push",
        "env FOO=1 git push",
        " git push",
        "git  push",
        "git push --force",
        "g'it' push",
        "g\"it\" push",
        "echo x; git push",
        "echo x | git push",
    ] {
        let request =
            PolicyRequest::new("shell", json!({"command": command}), ".").with_content(command);
        assert_eq!(
            engine.check(&request).behavior(),
            PermissionBehavior::Deny,
            "command {command:?} bypassed the deny"
        );
    }
    let allowed =
        PolicyRequest::new("shell", json!({"command": "git pull"}), ".").with_content("git pull");
    assert_eq!(engine.check(&allowed).behavior(), PermissionBehavior::Allow);
}

#[test]
fn a_specific_allow_rule_replaces_a_tool_wide_ask() {
    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Ask,
        "mytool",
    ));
    let engine = PolicyEngine::new(PermissionMode::Default, rules, ".");
    engine.add_rule(session_rule("mytool(a)").unwrap());
    assert_eq!(
        engine
            .check(&PolicyRequest::new("mytool", json!({}), ".").with_content("a"))
            .behavior(),
        PermissionBehavior::Allow
    );
    assert_eq!(
        engine
            .check(&PolicyRequest::new("mytool", json!({}), ".").with_content("b"))
            .behavior(),
        PermissionBehavior::Ask
    );
}

#[test]
fn deny_beats_allow() {
    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Allow,
        "shell",
    ));
    rules.add(rule(
        PermissionRuleSource::Policy,
        PermissionBehavior::Deny,
        "shell",
    ));
    let engine = PolicyEngine::new(PermissionMode::Default, rules, ".");
    assert_eq!(
        engine
            .check(&PolicyRequest::new("shell", json!({}), "."))
            .behavior(),
        PermissionBehavior::Deny
    );
}

#[test]
fn dont_ask_turns_ask_into_deny() {
    let engine = PolicyEngine::new(PermissionMode::DontAsk, RuleSet::default(), ".");
    assert_eq!(
        engine
            .check(&PolicyRequest::new("test_tool", json!({}), "."))
            .behavior(),
        PermissionBehavior::Deny
    );
}

#[test]
fn bypass_allows_ordinary_shell_but_not_protected_paths() {
    let temp = TempDir::new().unwrap();
    let engine = PolicyEngine::new(
        PermissionMode::BypassPermissions,
        RuleSet::default(),
        temp.path(),
    );
    let shell = engine.check(
        &PolicyRequest::new(
            "shell",
            json!({"command": "echo hi"}),
            temp.path().to_string_lossy(),
        )
        .with_content("echo hi"),
    );
    assert_eq!(shell.behavior(), PermissionBehavior::Allow);
    let protected = engine.check(&PolicyRequest::new(
        "write_file",
        json!({"path": ".git/config"}),
        temp.path().to_string_lossy(),
    ));
    assert_eq!(protected.behavior(), PermissionBehavior::Deny);
}

#[test]
fn bypass_still_honors_managed_ask_rules() {
    let temp = TempDir::new().unwrap();
    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::Policy,
        PermissionBehavior::Ask,
        "shell",
    ));
    let engine = PolicyEngine::new(PermissionMode::BypassPermissions, rules, temp.path());
    let request = PolicyRequest::new(
        "shell",
        json!({"command": "echo hi"}),
        temp.path().to_string_lossy(),
    )
    .with_content("echo hi");
    assert_eq!(engine.check(&request).behavior(), PermissionBehavior::Ask);

    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Ask,
        "shell",
    ));
    let engine = PolicyEngine::new(PermissionMode::BypassPermissions, rules, temp.path());
    assert_eq!(engine.check(&request).behavior(), PermissionBehavior::Allow);
}

#[test]
fn path_policy_boundaries_and_protected_paths() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let policy = PathPolicy::new(workspace.path());
    assert_eq!(
        policy.check_write(&workspace.path().join("file"), workspace.path()),
        SafetyVerdict::Allow
    );
    assert!(matches!(
        policy.check_write(&outside.path().join("file"), workspace.path()),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        policy.check_write(&workspace.path().join(".git/config"), workspace.path()),
        SafetyVerdict::Deny(_)
    ));
    assert!(matches!(
        policy.check_read(&workspace.path().join(".git/config"), workspace.path()),
        SafetyVerdict::AskProtected(_)
    ));
}

#[test]
fn path_policy_allows_configured_roots() {
    let workspace = TempDir::new().unwrap();
    let extra = TempDir::new().unwrap();
    let other = TempDir::new().unwrap();
    let policy = PathPolicy::new(workspace.path()).with_roots(vec![extra.path().to_path_buf()]);
    assert_eq!(
        policy.check_write(&extra.path().join("file"), workspace.path()),
        SafetyVerdict::Allow
    );
    assert_eq!(
        policy.check_read(&extra.path().join("file"), workspace.path()),
        SafetyVerdict::Allow
    );
    assert!(matches!(
        policy.check_write(&other.path().join("file"), workspace.path()),
        SafetyVerdict::Ask(_)
    ));
    // Protection applies inside a granted root too.
    assert!(matches!(
        policy.check_write(&extra.path().join(".git/config"), workspace.path()),
        SafetyVerdict::Deny(_)
    ));
}

#[test]
fn shell_policy_reads_a_path_in_a_granted_root() {
    let workspace = TempDir::new().unwrap();
    let extra = TempDir::new().unwrap();
    let roots = vec![extra.path().to_path_buf()];
    let command = format!("cat \"{}\"", extra.path().join("file").display());
    assert_eq!(
        ShellPolicy.check_with_roots(&command, workspace.path(), workspace.path(), &roots),
        SafetyVerdict::Allow
    );
    assert!(matches!(
        ShellPolicy.check_with_roots(&command, workspace.path(), workspace.path(), &[]),
        SafetyVerdict::Ask(_)
    ));
}

#[test]
fn path_policy_checks_the_resolved_symlink_target() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let link = workspace.path().join("escape");
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(outside.path(), &link).is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_dir(outside.path(), &link).is_ok();
    if !created {
        return;
    }
    let policy = PathPolicy::new(workspace.path());
    assert!(matches!(
        policy.check_read(&link.join("secret.txt"), workspace.path()),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        policy.check_write(&link.join("new.txt"), workspace.path()),
        SafetyVerdict::Ask(_)
    ));
}

#[cfg(unix)]
#[test]
fn unix_path_cases_are_distinct_on_a_case_sensitive_filesystem() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(workspace.join(".git")).unwrap();
    std::fs::write(workspace.join(".git/config"), "x").unwrap();
    let policy = PathPolicy::new(&workspace);
    assert!(matches!(
        policy.check_write(&workspace.join(".git/config"), &workspace),
        SafetyVerdict::Deny(_)
    ));
    std::fs::write(temp.path().join("case-probe"), "").unwrap();
    // A case-insensitive volume (the APFS default) resolves both spellings to
    // the same file, so only the protected-name check above applies.
    if !temp.path().join("CASE-PROBE").exists() {
        assert_eq!(
            policy.check_write(&workspace.join(".GIT/config"), &workspace),
            SafetyVerdict::Allow,
            ".GIT is a distinct name on a case-sensitive filesystem"
        );
        assert!(matches!(
            policy.check_write(&temp.path().join("WORKSPACE/file"), &workspace),
            SafetyVerdict::Ask(_)
        ));
    }
}

#[cfg(unix)]
#[test]
fn unix_symlinks_resolve_before_the_policy_decision() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let protected = workspace.path().join(".git");
    std::fs::create_dir(&protected).unwrap();
    std::fs::write(protected.join("config"), "x").unwrap();
    std::fs::write(workspace.path().join("inside.txt"), "x").unwrap();
    std::fs::write(outside.path().join("secret.txt"), "x").unwrap();
    std::os::unix::fs::symlink(protected.join("config"), workspace.path().join("git-link"))
        .unwrap();
    std::os::unix::fs::symlink(
        workspace.path().join("inside.txt"),
        workspace.path().join("inside-link"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        workspace.path().join("outside-link"),
    )
    .unwrap();
    let policy = PathPolicy::new(workspace.path());
    assert!(matches!(
        policy.check_read(&workspace.path().join("git-link"), workspace.path()),
        SafetyVerdict::AskProtected(_)
    ));
    assert!(matches!(
        policy.check_write(&workspace.path().join("git-link"), workspace.path()),
        SafetyVerdict::Deny(_)
    ));
    assert_eq!(
        policy.check_read(&workspace.path().join("inside-link"), workspace.path()),
        SafetyVerdict::Allow
    );
    assert!(matches!(
        policy.check_write(&workspace.path().join("outside-link"), workspace.path()),
        SafetyVerdict::Ask(_)
    ));
}

#[test]
fn path_policy_rejects_unc_and_expansion() {
    let workspace = TempDir::new().unwrap();
    let policy = PathPolicy::new(workspace.path());
    for path in [
        r"\\server\share",
        "~/secret",
        "$HOME/secret",
        "CON",
        "file.",
    ] {
        assert!(
            matches!(
                policy.check_read(Path::new(path), workspace.path()),
                SafetyVerdict::Deny(_)
            ),
            "{path}"
        );
    }
}

#[test]
fn shell_read_only_allowlist_is_flag_aware() {
    let workspace = TempDir::new().unwrap();
    let cwd = workspace.path();
    assert_eq!(ShellPolicy.check("ls", cwd, cwd), SafetyVerdict::Allow);
    assert!(matches!(
        ShellPolicy.check("git status --short", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("echo hi", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("rg --pre 'echo pwn' pattern", cwd, cwd),
        SafetyVerdict::Deny(_)
    ));
    assert!(matches!(
        ShellPolicy.check("git diff --output=/tmp/x", cwd, cwd),
        SafetyVerdict::Ask(_) | SafetyVerdict::Deny(_)
    ));
    assert!(matches!(
        ShellPolicy.check("cat ~/.ssh/id_rsa", cwd, cwd),
        SafetyVerdict::Deny(_)
    ));
    assert!(matches!(
        ShellPolicy.check("cat /etc/passwd", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("FOO=bar git status", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("git status && ls", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("cat note.txt > out.txt", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("ls 2>/dev/null", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("cat note.txt < other.txt", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("rm -rf /", cwd, cwd),
        SafetyVerdict::Deny(_)
    ));
}

#[cfg(unix)]
#[test]
fn posix_shell_policy_reuses_the_read_only_semantics() {
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("note.txt"), "x").unwrap();
    let cwd = workspace.path();
    assert_eq!(ShellPolicy.check("ls", cwd, cwd), SafetyVerdict::Allow);
    assert_eq!(ShellPolicy.check("ls -la", cwd, cwd), SafetyVerdict::Allow);
    assert_eq!(
        ShellPolicy.check("cat 'note.txt'", cwd, cwd),
        SafetyVerdict::Allow
    );
    // POSIX backslash escaping is a shell-level escape, not a path separator.
    assert_eq!(
        ShellPolicy.check("cat note\\.txt", cwd, cwd),
        SafetyVerdict::Allow
    );
    assert!(matches!(
        ShellPolicy.check("cat ../outside.txt", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("cat /etc/hosts", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("ls; pwd", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("ls | wc", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("ls > out", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("$(pwd)", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("FOO=1 ls", cwd, cwd),
        SafetyVerdict::Ask(_)
    ));
    assert!(matches!(
        ShellPolicy.check("rm -rf /", cwd, cwd),
        SafetyVerdict::Deny(_)
    ));
}

#[cfg(windows)]
#[test]
fn shell_paths_with_single_quotes_resolve_like_powershell() {
    let workspace = TempDir::new().unwrap();
    let cwd = workspace.path();
    let verdict = ShellPolicy.check("cat x\\..\\'..'\\win.ini", cwd, cwd);
    assert!(
        matches!(verdict, SafetyVerdict::Ask(_) | SafetyVerdict::Deny(_)),
        "{verdict:?}"
    );
}

#[test]
fn approval_service_is_closed() {
    let never = ApprovalService::new(ApprovalPolicy::Never, None);
    let request = ApprovalRequest::new(ToolCallId::new("call-1").unwrap(), "shell", "approval");
    assert_eq!(never.decide(&request), ApprovalOutcome::Rejected);
    let ask = ApprovalService::new(
        ApprovalPolicy::Ask,
        Some(std::sync::Arc::new(AutoAnswerer::new(
            ApprovalOutcome::AllowedOnce,
        ))),
    );
    assert_eq!(ask.decide(&request), ApprovalOutcome::AllowedOnce);
}

#[test]
fn accept_edits_allows_writes_and_plan_denies_them() {
    let request = || {
        PolicyRequest::new("write_file", json!({"path": "a.txt"}), ".")
            .with_safety(SafetyVerdict::Allow)
    };
    let accept = PolicyEngine::new(PermissionMode::AcceptEdits, RuleSet::default(), ".");
    assert_eq!(
        accept.check(&request()).behavior(),
        PermissionBehavior::Allow
    );
    let plan = PolicyEngine::new(PermissionMode::Plan, RuleSet::default(), ".");
    assert_eq!(plan.check(&request()).behavior(), PermissionBehavior::Deny);
    let outside = PolicyRequest::new("write_file", json!({"file_path": "a.txt"}), ".").with_safety(
        SafetyVerdict::Ask("path is outside the workspace".to_string()),
    );
    assert_eq!(plan.check(&outside).behavior(), PermissionBehavior::Deny);
}

#[test]
fn plan_mode_denies_mcp_capabilities_but_allows_todo_metadata() {
    let plan = PolicyEngine::new(PermissionMode::Plan, RuleSet::default(), ".");
    let destructive = PolicyRequest::new("mcp__fixture__write", json!({}), ".")
        .with_safety(SafetyVerdict::Allow)
        .with_tool_capabilities(aox_policy::PolicyToolCapabilities {
            read_only: false,
            destructive: true,
            open_world: true,
        });
    assert_eq!(
        plan.check(&destructive).behavior(),
        PermissionBehavior::Deny
    );
    let todo = PolicyRequest::new("todo_write", json!({"todos": []}), ".")
        .with_safety(SafetyVerdict::Allow)
        .with_tool_capabilities(aox_policy::PolicyToolCapabilities {
            read_only: false,
            destructive: false,
            open_world: false,
        });
    assert_ne!(plan.check(&todo).behavior(), PermissionBehavior::Deny);
}

#[test]
fn shell_deny_rules_match_quoting_and_wrappers() {
    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::Project,
        PermissionBehavior::Deny,
        "shell(git push:*)",
    ));
    let engine = PolicyEngine::new(PermissionMode::BypassPermissions, rules, ".");
    let mut commands = vec![
        "\"git\" push".to_string(),
        "command git push".to_string(),
        "nohup git push".to_string(),
        "env -i git push".to_string(),
        "env -- git push".to_string(),
        "env -u FOO git push".to_string(),
        "sh -c \"git push\"".to_string(),
        "bash -c \"git push\"".to_string(),
        "eval \"git push\"".to_string(),
        "$(git push)".to_string(),
        "echo $(git push)".to_string(),
        "`git push`".to_string(),
        "xargs git push".to_string(),
        "xargs -I {} git push".to_string(),
    ];
    if cfg!(windows) {
        commands.push("GIT push".to_string());
        commands.push("g^it push".to_string());
        commands.push("cmd /c \"git push\"".to_string());
    } else {
        commands.push("'git' push".to_string());
        commands.push(r"\git push".to_string());
        commands.push("g''it push".to_string());
        commands.push("bash -c 'git push'".to_string());
    }
    for command in commands {
        let request =
            PolicyRequest::new("shell", json!({"command": command}), ".").with_content(&command);
        assert_eq!(
            engine.check(&request).behavior(),
            PermissionBehavior::Deny,
            "command {command:?} bypassed the deny"
        );
    }
    let unrelated = PolicyRequest::new("shell", json!({"command": "echo git push"}), ".")
        .with_content("echo git push");
    assert_eq!(
        engine.check(&unrelated).behavior(),
        PermissionBehavior::Allow
    );
}

#[cfg(windows)]
#[test]
fn windows_shell_paths_keep_their_backslashes() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let secret = outside.path().join("id_rsa");
    std::fs::write(&secret, "x").unwrap();
    let command = format!("grep secret {}", secret.display());
    let verdict = ShellPolicy.check(&command, workspace.path(), workspace.path());
    assert!(
        !matches!(verdict, SafetyVerdict::Allow),
        "backslash path was not checked: {verdict:?}"
    );
}

#[test]
fn memory_writes_are_allowed_inside_the_memory_directory_only() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    std::fs::create_dir_all(workspace.join(".aox/memory")).unwrap();
    let engine = PolicyEngine::new(PermissionMode::Default, RuleSet::default(), workspace);
    let inside = PolicyRequest::new(
        "write_file",
        json!({"file_path": ".aox/memory/note.md", "content": "remember this"}),
        workspace.to_string_lossy(),
    )
    .with_content(".aox/memory/note.md");
    assert_eq!(engine.check(&inside).behavior(), PermissionBehavior::Allow);
    let edit = PolicyRequest::new(
        "edit_file",
        json!({"file_path": ".aox/memory/note.md", "old_string": "a", "new_string": "b"}),
        workspace.to_string_lossy(),
    )
    .with_content(".aox/memory/note.md");
    assert_eq!(engine.check(&edit).behavior(), PermissionBehavior::Allow);
    let outside = PolicyRequest::new(
        "write_file",
        json!({"file_path": ".aox/memory/../secret.md", "content": "x"}),
        workspace.to_string_lossy(),
    )
    .with_content(".aox/memory/../secret.md");
    assert_eq!(engine.check(&outside).behavior(), PermissionBehavior::Deny);

    let secret = PolicyRequest::new(
        "write_file",
        json!({
            "file_path": ".aox/memory/note.md",
            "content": "token: sk-ant-abcdefghijklmnopqrstuvwxyz0123456789"
        }),
        workspace.to_string_lossy(),
    )
    .with_content(".aox/memory/note.md");
    assert_eq!(engine.check(&secret).behavior(), PermissionBehavior::Deny);

    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Deny,
        "write_file(.aox/memory/note.md)",
    ));
    let denied = PolicyEngine::new(PermissionMode::Default, rules, workspace);
    assert_eq!(denied.check(&inside).behavior(), PermissionBehavior::Deny);

    let plan = PolicyEngine::new(PermissionMode::Plan, RuleSet::default(), workspace);
    assert_eq!(plan.check(&inside).behavior(), PermissionBehavior::Deny);
}

#[test]
fn the_memory_tool_is_allowed_except_in_plan_mode_and_scans_secrets() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    let engine = PolicyEngine::new(PermissionMode::Default, RuleSet::default(), workspace);
    let request = PolicyRequest::new(
        "memory_write",
        json!({
            "name": "note",
            "description": "A durable note",
            "type": "project",
            "content": "remember this"
        }),
        workspace.to_string_lossy(),
    );
    assert_eq!(engine.check(&request).behavior(), PermissionBehavior::Allow);
    let secret = PolicyRequest::new(
        "memory_write",
        json!({
            "name": "note",
            "description": "A durable note",
            "type": "project",
            "content": "token: sk-ant-abcdefghijklmnopqrstuvwxyz0123456789"
        }),
        workspace.to_string_lossy(),
    );
    assert_eq!(engine.check(&secret).behavior(), PermissionBehavior::Deny);
    let plan = PolicyEngine::new(PermissionMode::Plan, RuleSet::default(), workspace);
    assert_eq!(plan.check(&request).behavior(), PermissionBehavior::Deny);
}

#[test]
fn mcp_content_scopes_are_rejected() {
    let error = PermissionRule::parse(
        PermissionRuleSource::User,
        PermissionBehavior::Allow,
        "mcp__fixture__echo(hello)",
    )
    .unwrap_err();
    assert_eq!(error, RuleParseError::McpContentUnsupported);
    assert!(PermissionRule::parse(
        PermissionRuleSource::User,
        PermissionBehavior::Allow,
        "shell(git status:*)"
    )
    .is_ok());
}

#[test]
fn auto_allows_unlisted_workspace_work_but_keeps_deny_ask_and_open_world() {
    use aox_policy::PolicyToolCapabilities;
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    std::fs::create_dir(workspace.join(".aox")).unwrap();
    let engine = PolicyEngine::new(PermissionMode::Auto, RuleSet::default(), workspace);
    let write = |path: &Path| {
        PolicyRequest::new(
            "write_file",
            json!({"file_path": path, "content": "x"}),
            workspace.to_string_lossy(),
        )
        .with_tool_capabilities(PolicyToolCapabilities {
            read_only: false,
            destructive: true,
            open_world: false,
        })
    };
    assert_eq!(
        engine.check(&write(&workspace.join("note.txt"))).behavior(),
        PermissionBehavior::Allow
    );
    assert_eq!(
        engine
            .check(&write(&workspace.join(".aox/state")))
            .behavior(),
        PermissionBehavior::Deny
    );
    assert_eq!(
        engine
            .check(&write(&temp.path().parent().unwrap().join("outside.txt")))
            .behavior(),
        PermissionBehavior::Ask
    );

    let mcp = PolicyRequest::new("mcp__server__tool", json!({}), workspace.to_string_lossy())
        .with_tool_capabilities(PolicyToolCapabilities {
            read_only: false,
            destructive: true,
            open_world: true,
        });
    assert_eq!(engine.check(&mcp).behavior(), PermissionBehavior::Ask);

    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Deny,
        "write_file",
    ));
    let denied = PolicyEngine::new(PermissionMode::Auto, rules, workspace);
    assert_eq!(
        denied.check(&write(&workspace.join("note.txt"))).behavior(),
        PermissionBehavior::Deny
    );

    let mut rules = RuleSet::default();
    rules.add(rule(
        PermissionRuleSource::User,
        PermissionBehavior::Ask,
        "write_file",
    ));
    let asked = PolicyEngine::new(PermissionMode::Auto, rules, workspace);
    assert_eq!(
        asked.check(&write(&workspace.join("note.txt"))).behavior(),
        PermissionBehavior::Ask
    );
}

#[test]
fn mode_can_change_at_runtime() {
    use aox_policy::PolicyToolCapabilities;
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    let engine = PolicyEngine::new(PermissionMode::Default, RuleSet::default(), workspace);
    let request = PolicyRequest::new(
        "write_file",
        json!({"file_path": workspace.join("note.txt"), "content": "x"}),
        workspace.to_string_lossy(),
    )
    .with_tool_capabilities(PolicyToolCapabilities {
        read_only: false,
        destructive: true,
        open_world: false,
    });
    assert_eq!(engine.check(&request).behavior(), PermissionBehavior::Ask);
    engine.set_mode(PermissionMode::Auto);
    assert_eq!(engine.check(&request).behavior(), PermissionBehavior::Allow);
    engine.set_mode(PermissionMode::Default);
    assert_eq!(engine.check(&request).behavior(), PermissionBehavior::Ask);
}
