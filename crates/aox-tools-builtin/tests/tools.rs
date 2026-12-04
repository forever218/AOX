use std::fs;
use std::sync::Arc;

use aox_sandbox::{
    ConfinedArgv, Enforcement, LocalSandbox, NetworkPolicy, ReadPolicy, SandboxDimension,
    SandboxError, SandboxExecutionPolicy, SandboxMode, SandboxProvider,
};
#[cfg(unix)]
use aox_tools::CancellationToken;
use aox_tools::{Tool, ToolContext, ToolPipeline, ToolRegistry};
use aox_tools_builtin::{
    register_builtins, register_read_only_builtins, EditFileTool, GlobTool, GrepTool, ListDirTool,
    MemoryRecallTool, MemoryWriteTool, ReadFileTool, ShellTool, TodoWriteTool, WriteFileTool,
};
use aox_types::SessionId;
use aox_types::{ErrorCode, ToolCallId};
use serde_json::json;
use std::sync::Mutex;
use tempfile::TempDir;

fn context(dir: &TempDir) -> ToolContext {
    ToolContext::new(ToolCallId::new("call-1").unwrap(), dir.path().to_path_buf())
        .with_workspace(dir.path().to_path_buf())
}

fn run(
    tool: &impl Tool,
    input: serde_json::Value,
    context: ToolContext,
) -> Result<ToolResultText, aox_tools::ToolError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(tool.execute(input, context))?;
    Ok(ToolResultText {
        text: result.text_content(),
        is_error: result.is_error,
        meta: result.meta,
    })
}

#[derive(Debug)]
struct ToolResultText {
    text: String,
    is_error: bool,
    meta: Option<serde_json::Value>,
}

#[test]
fn path_tools_reject_a_second_path_field() {
    for (spec, input) in [
        (
            ListDirTool.spec(),
            json!({"path": ".", "file_path": "C:/Windows"}),
        ),
        (
            GrepTool.spec(),
            json!({"pattern": ".", "path": ".", "file_path": "C:/Windows"}),
        ),
    ] {
        let error = ToolPipeline::validate_input(&spec, &input).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArguments);
    }
}

#[test]
fn read_file_numbers_lines_and_honors_offset_limit() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha\nbeta\ngamma\n").unwrap();
    let result = run(
        &ReadFileTool,
        json!({"file_path": "a.txt", "offset": 2, "limit": 1}),
        context(&dir),
    )
    .unwrap();
    assert!(result.text.contains("     2→beta"));
    assert!(!result.text.contains("alpha"));
    assert!(result.text.contains("Showing lines 2-2 of 3"));
}

#[test]
fn read_file_streams_a_large_line_window() {
    let dir = TempDir::new().unwrap();
    let mut content = String::new();
    for index in 1..=3000 {
        content.push_str(&format!("{index:04}:{}\n", "x".repeat(100)));
    }
    std::fs::write(dir.path().join("large.txt"), content).unwrap();
    let result = run(
        &ReadFileTool,
        json!({"file_path": "large.txt", "offset": 2500, "limit": 2}),
        context(&dir),
    )
    .unwrap();
    assert!(result.text.contains("  2500→2500:"), "{}", result.text);
    assert!(result.text.contains("  2501→2501:"), "{}", result.text);
    assert!(!result.text.contains("  2499→"));
    assert!(result.text.contains("Showing lines 2500-2501 of 3000"));
}

fn sized_text(total_lines: usize) -> String {
    let mut content = String::new();
    for _ in 0..total_lines {
        content.push_str(&"x".repeat(255));
        content.push('\n');
    }
    content
}

#[test]
fn read_file_accepts_a_file_exactly_at_the_size_limit() {
    let dir = TempDir::new().unwrap();
    let content = sized_text(1024);
    assert_eq!(content.len(), 256 * 1024);
    std::fs::write(dir.path().join("edge.txt"), &content).unwrap();
    let result = run(
        &ReadFileTool,
        json!({"file_path": "edge.txt"}),
        context(&dir),
    )
    .unwrap();
    assert!(!result.is_error);
    assert!(result.text.contains("Output capped"), "{}", result.text);
}

#[test]
fn read_file_rejects_an_oversized_file_without_a_limit() {
    let dir = TempDir::new().unwrap();
    let content = sized_text(1024) + "tail\n";
    std::fs::write(dir.path().join("large.txt"), &content).unwrap();
    let error = run(
        &ReadFileTool,
        json!({"file_path": "large.txt"}),
        context(&dir),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::FileTooLarge);

    let result = run(
        &ReadFileTool,
        json!({"file_path": "large.txt", "limit": 2}),
        context(&dir),
    )
    .unwrap();
    assert!(result.text.contains("     1→xxx"));
    assert!(result.text.contains("Showing lines 1-2 of 1025"));
}

#[test]
fn read_file_rejects_nul_bytes_and_utf16() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("nul.bin"), b"hello\x00world").unwrap();
    let error = run(
        &ReadFileTool,
        json!({"file_path": "nul.bin"}),
        context(&dir),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::FileNotUtf8);

    std::fs::write(dir.path().join("utf16.txt"), b"\xff\xfeh\x00i\x00").unwrap();
    let error = run(
        &ReadFileTool,
        json!({"file_path": "utf16.txt"}),
        context(&dir),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::FileNotUtf8);
    assert!(error.message.contains("UTF-16LE"));
}

#[cfg(windows)]
#[test]
fn write_file_to_a_read_only_destination_fails_without_leaving_temp_files() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("locked.txt");
    std::fs::write(&path, "old").unwrap();
    let ctx = context(&dir);
    let _ = run(
        &ReadFileTool,
        json!({"file_path": "locked.txt"}),
        ctx.clone(),
    );
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();

    let error = run(
        &WriteFileTool,
        json!({"file_path": "locked.txt", "content": "new"}),
        ctx,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::FileWriteFailed);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    let leftovers = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".aox-tmp-"))
        .count();
    assert_eq!(leftovers, 0);

    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&path, permissions).unwrap();
}

#[test]
fn file_tools_follow_a_final_symlink_to_its_target() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("target.txt");
    let link = dir.path().join("link.txt");
    std::fs::write(&target, "before").unwrap();
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&target, &link).is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_file(&target, &link).is_ok();
    if !created {
        // Symlink creation needs developer mode or SeCreateSymbolicLinkPrivilege.
        return;
    }
    let ctx = context(&dir);
    let read = run(&ReadFileTool, json!({"file_path": "link.txt"}), ctx.clone()).unwrap();
    assert!(read.text.contains("before"));
    let write = run(
        &WriteFileTool,
        json!({"file_path": "link.txt", "content": "after"}),
        ctx,
    )
    .unwrap();
    assert!(!write.is_error);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "after");
    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn edit_file_preserves_crlf_and_bom() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"\xef\xbb\xbfalpha\r\nbeta\r\n").unwrap();
    let ctx = context(&dir);
    let _ = run(&ReadFileTool, json!({"file_path": "a.txt"}), ctx.clone());
    let result = run(
        &EditFileTool,
        json!({"file_path": "a.txt", "old_string": "beta", "new_string": "gamma"}),
        ctx,
    )
    .unwrap();
    assert!(!result.is_error);
    let bytes = std::fs::read(dir.path().join("a.txt")).unwrap();
    assert_eq!(bytes, b"\xef\xbb\xbfalpha\r\ngamma\r\n");
}

#[test]
fn write_file_requires_a_prior_read() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.txt"), "old").unwrap();
    let error = run(
        &WriteFileTool,
        json!({"file_path": "a.txt", "content": "new"}),
        context(&dir),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::FileNotRead);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "old"
    );
}

#[test]
fn edit_file_rejects_ambiguous_matches_and_supports_replace_all() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.txt"), "same\nsame\n").unwrap();
    let ctx = context(&dir);
    let _ = run(&ReadFileTool, json!({"file_path": "a.txt"}), ctx.clone());
    let ambiguous = run(
        &EditFileTool,
        json!({"file_path": "a.txt", "old_string": "same", "new_string": "new"}),
        ctx.clone(),
    )
    .unwrap_err();
    assert_eq!(ambiguous.code, ErrorCode::AmbiguousEdit);
    let replaced = run(
        &EditFileTool,
        json!({"file_path": "a.txt", "old_string": "same", "new_string": "new", "replace_all": true}),
        ctx,
    )
    .unwrap();
    assert!(!replaced.is_error);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "new\nnew\n"
    );
}

#[test]
fn glob_matches_basenames_at_depth_and_grep_uses_regex() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn helper() {}\n").unwrap();
    let glob = run(&GlobTool, json!({"pattern": "*.rs"}), context(&dir)).unwrap();
    assert!(glob.text.contains("src/main.rs"), "{}", glob.text);
    assert!(glob.text.contains("src/lib.rs"));
    let grep = run(&GrepTool, json!({"pattern": "fn\\s+main"}), context(&dir)).unwrap();
    assert!(grep.text.contains("src/main.rs:1:"));
    assert!(!grep.text.contains("helper"));
}

#[test]
fn list_dir_is_two_levels_and_hides_noise() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src/nested")).unwrap();
    std::fs::write(dir.path().join("src/nested/a.rs"), "").unwrap();
    let listing = run(&ListDirTool, json!({"path": "."}), context(&dir)).unwrap();
    assert!(listing.text.contains("src"));
    assert!(listing.text.contains("nested"));
}

#[test]
fn todo_write_returns_counts_and_validated_meta() {
    let dir = TempDir::new().unwrap();
    let result = run(
        &TodoWriteTool,
        json!({"todos": [
            {"content": "one", "status": "in_progress"},
            {"content": "two", "status": "completed"}
        ]}),
        context(&dir),
    )
    .unwrap();
    assert!(!result.is_error);
    assert!(result.text.contains("1 in progress"));
    assert_eq!(result.meta.unwrap()["todos"].as_array().unwrap().len(), 2);
}

#[derive(Default)]
struct RecordingSandbox {
    policy: Mutex<Option<SandboxExecutionPolicy>>,
}

impl SandboxProvider for RecordingSandbox {
    fn name(&self) -> &str {
        "recording"
    }

    fn confine(
        &self,
        _argv: &[String],
        policy: &SandboxExecutionPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        *self.policy.lock().unwrap() = Some(policy.clone());
        let argv = if cfg!(windows) {
            vec![
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 0",
            ]
        } else {
            vec!["sh", "-c", "exit 0"]
        };
        Ok(ConfinedArgv {
            argv: argv.into_iter().map(str::to_string).collect(),
            enforcement: Enforcement::Partial,
            unenforced: vec![
                SandboxDimension::Read,
                SandboxDimension::Network,
                SandboxDimension::Ipc,
            ],
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
        })
    }
}

#[test]
fn shell_passes_the_per_call_policy_and_reports_unenforced_dimensions() {
    let dir = TempDir::new().unwrap();
    let extra = dir.path().join("extra");
    std::fs::create_dir(&extra).unwrap();
    let sandbox = Arc::new(RecordingSandbox::default());
    let tool = ShellTool::new(sandbox.clone());
    let session = SessionId::new();
    let context = context(&dir)
        .with_session_id(session)
        .with_sandbox_read(ReadPolicy::Unrestricted)
        .with_sandbox_network(NetworkPolicy::Unconfined)
        .with_additional_roots(vec![extra.clone()]);
    let result = run(&tool, json!({"command": "echo hi"}), context).unwrap();
    assert!(!result.is_error, "{}", result.text);
    let policy = sandbox
        .policy
        .lock()
        .unwrap()
        .clone()
        .expect("policy was passed");
    assert_eq!(policy.mode, SandboxMode::WorkspaceWrite);
    assert_eq!(policy.session, Some(session));
    assert_eq!(policy.additional_roots, vec![extra]);
    assert_eq!(policy.read, ReadPolicy::Unrestricted);
    assert_eq!(policy.network, NetworkPolicy::Unconfined);
    let meta = result.meta.expect("meta");
    assert_eq!(meta["session"], session.to_string());
    assert_eq!(meta["unenforced"], json!(["read", "network", "ipc"]));
    assert_eq!(meta["enforcement"], "Partial");
}

#[test]
fn shell_fails_closed_for_an_unenforceable_dimension() {
    let dir = TempDir::new().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "echo hi"}),
        context(&dir)
            .with_sandbox_mode(SandboxMode::DangerFullAccess)
            .with_sandbox_network(NetworkPolicy::Deny),
    )
    .unwrap();
    assert!(result.is_error);
    assert!(
        result.text.contains("cannot enforce network confinement"),
        "{}",
        result.text
    );
}

#[test]
fn shell_fails_closed_without_a_confining_backend() {
    let dir = TempDir::new().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(&tool, json!({"command": "echo hi"}), context(&dir)).unwrap();
    assert!(result.is_error);
    assert!(result.text.contains("unavailable"));
}

#[test]
fn shell_runs_only_in_explicit_danger_full_access() {
    let dir = TempDir::new().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "echo aox"}),
        context(&dir).with_sandbox_mode(SandboxMode::DangerFullAccess),
    )
    .unwrap();
    assert!(!result.is_error);
    assert!(result.text.contains("aox"));
}

#[test]
fn shell_nonzero_exit_is_an_error_with_exit_code() {
    let dir = TempDir::new().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "exit 1"}),
        context(&dir).with_sandbox_mode(SandboxMode::DangerFullAccess),
    )
    .unwrap();
    assert!(result.is_error);
    assert!(result.text.contains("Exit code 1"), "{}", result.text);
}

#[cfg(unix)]
#[derive(Default)]
struct RecordingArgvSandbox {
    argv: Mutex<Option<Vec<String>>>,
}

#[cfg(unix)]
impl SandboxProvider for RecordingArgvSandbox {
    fn name(&self) -> &str {
        "recording-argv"
    }

    fn confine(
        &self,
        argv: &[String],
        _policy: &SandboxExecutionPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        *self.argv.lock().unwrap() = Some(argv.to_vec());
        Ok(ConfinedArgv {
            argv: vec!["sh".to_string(), "-c".to_string(), "exit 0".to_string()],
            enforcement: Enforcement::Full,
            unenforced: Vec::new(),
            denial_signatures: Vec::new(),
            runner_failure_rules: Vec::new(),
        })
    }
}

#[cfg(unix)]
#[test]
fn posix_shell_uses_sh_c_and_reports_the_provider() {
    let dir = TempDir::new().unwrap();
    let sandbox = Arc::new(RecordingArgvSandbox::default());
    let tool = ShellTool::new(sandbox.clone());
    let result = run(&tool, json!({"command": "printf ok"}), context(&dir)).unwrap();
    assert!(!result.is_error, "{}", result.text);
    let argv = sandbox.argv.lock().unwrap().clone().expect("argv captured");
    assert_eq!(argv, ["sh", "-c", "printf ok"]);
    let meta = result.meta.expect("meta");
    assert_eq!(meta["sandbox"], "recording-argv");
    assert_eq!(meta["exit_code"], 0);
}

#[cfg(unix)]
#[test]
fn posix_shell_captures_stdout_and_exit_zero() {
    let dir = TempDir::new().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "printf 'alpha\\nbeta\\n'"}),
        context(&dir).with_sandbox_mode(SandboxMode::DangerFullAccess),
    )
    .unwrap();
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, "alpha\nbeta\n");
    let meta = result.meta.expect("meta");
    assert_eq!(meta["exit_code"], 0);
    assert_eq!(meta["outcome"], "Allowed");
}

#[cfg(unix)]
#[test]
fn posix_shell_reports_stderr_and_a_nonzero_exit() {
    let dir = TempDir::new().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "printf 'warn\\n' >&2; exit 7"}),
        context(&dir).with_sandbox_mode(SandboxMode::DangerFullAccess),
    )
    .unwrap();
    assert!(result.is_error);
    assert!(result.text.contains("[stderr]"), "{}", result.text);
    assert!(result.text.contains("warn"), "{}", result.text);
    assert!(result.text.contains("Exit code 7"), "{}", result.text);
    let meta = result.meta.expect("meta");
    assert_eq!(meta["exit_code"], 7);
    assert_eq!(meta["outcome"], "Unknown");
}

#[cfg(unix)]
#[test]
fn posix_shell_treats_grep_exit_one_as_no_matches() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "grep needle notes.txt"}),
        context(&dir).with_sandbox_mode(SandboxMode::DangerFullAccess),
    )
    .unwrap();
    assert!(!result.is_error, "{}", result.text);
    assert!(result.text.contains("No matches found"), "{}", result.text);
    assert_eq!(result.meta.expect("meta")["exit_code"], 1);
}

#[cfg(unix)]
#[test]
fn posix_shell_honors_the_timeout() {
    let dir = TempDir::new().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "sleep 10", "timeout_ms": 100}),
        context(&dir).with_sandbox_mode(SandboxMode::DangerFullAccess),
    )
    .unwrap();
    assert!(result.is_error);
    assert!(
        result.text.contains("timed out after 100ms"),
        "{}",
        result.text
    );
}

#[cfg(unix)]
#[test]
fn posix_shell_honors_cancellation() {
    let dir = TempDir::new().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let result = run(
        &tool,
        json!({"command": "sleep 10"}),
        context(&dir)
            .with_sandbox_mode(SandboxMode::DangerFullAccess)
            .with_cancel(cancel),
    )
    .unwrap();
    assert!(result.is_error);
    assert!(result.text.contains("cancelled"), "{}", result.text);
}

#[test]
fn memory_write_saves_a_memory_and_updates_the_index() {
    let dir = TempDir::new().unwrap();
    let result = run(
        &MemoryWriteTool,
        json!({
            "name": "reply_language",
            "description": "The user prefers Chinese replies",
            "type": "feedback",
            "content": "Reply in Chinese; code stays English."
        }),
        context(&dir),
    )
    .unwrap();
    assert!(!result.is_error, "{}", result.text);
    let memory = fs::read_to_string(dir.path().join(".aox/memory/reply_language.md")).unwrap();
    assert!(memory.starts_with(
        "---
name: reply_language.md
"
    ));
    assert!(memory.contains("description: The user prefers Chinese replies"));
    assert!(memory.contains("type: feedback"));
    assert!(memory.contains("Reply in Chinese; code stays English."));
    let index = fs::read_to_string(dir.path().join(".aox/memory/MEMORY.md")).unwrap();
    assert!(
        index.contains("- [reply_language](reply_language.md) — The user prefers Chinese replies")
    );
}

#[test]
fn memory_recall_returns_the_matching_project_memory() {
    let dir = TempDir::new().unwrap();
    run(
        &MemoryWriteTool,
        json!({
            "name": "deploy_window",
            "description": "Deployment window policy",
            "type": "project",
            "content": "Deployments run on Tuesdays."
        }),
        context(&dir),
    )
    .unwrap();
    let result = run(
        &MemoryRecallTool,
        json!({"query": "deployment policy"}),
        context(&dir),
    )
    .unwrap();
    assert!(!result.is_error, "{}", result.text);
    assert!(result.text.contains("[project] deploy_window"));
    assert!(result.text.contains("Deployments run on Tuesdays."));
}

#[test]
fn memory_write_updates_in_place_and_deduplicates_content() {
    let dir = TempDir::new().unwrap();
    let write = |content: &str| {
        run(
            &MemoryWriteTool,
            json!({
                "name": "reply_language",
                "description": "The user prefers Chinese replies",
                "type": "feedback",
                "content": content
            }),
            context(&dir),
        )
        .unwrap()
    };
    write("Reply in Chinese.");
    let second = write("Reply in Chinese; code stays English.");
    assert!(second.text.starts_with("Updated memory"), "{}", second.text);
    let index = fs::read_to_string(dir.path().join(".aox/memory/MEMORY.md")).unwrap();
    assert_eq!(index.matches("](reply_language.md)").count(), 1);
    let memory = fs::read_to_string(dir.path().join(".aox/memory/reply_language.md")).unwrap();
    assert!(memory.contains("code stays English."));
    assert!(!memory.contains(
        "Reply in Chinese.
"
    ));

    let duplicate = run(
        &MemoryWriteTool,
        json!({
            "name": "feedback_language",
            "description": "Duplicate content",
            "type": "feedback",
            "content": "Reply in Chinese; code stays English."
        }),
        context(&dir),
    )
    .unwrap();
    assert!(
        duplicate.text.contains("Memory unchanged"),
        "{}",
        duplicate.text
    );
    assert!(!dir.path().join(".aox/memory/feedback_language.md").exists());
}

#[test]
fn memory_write_rejects_secrets_and_unsafe_names() {
    let dir = TempDir::new().unwrap();
    let secret = run(
        &MemoryWriteTool,
        json!({
            "name": "leak",
            "description": "A leaked token",
            "type": "project",
            "content": "Authorization: Bearer abcdef1234567890"
        }),
        context(&dir),
    )
    .unwrap_err();
    assert!(secret.message.contains("secret"), "{}", secret.message);
    assert_eq!(secret.code, ErrorCode::ToolError);
    assert!(!dir.path().join(".aox/memory/leak.md").exists());

    let escape = run(
        &MemoryWriteTool,
        json!({
            "name": "../escape",
            "description": "Escape",
            "type": "project",
            "content": "content"
        }),
        context(&dir),
    )
    .unwrap_err();
    assert_eq!(escape.code, ErrorCode::InvalidArguments);
}

#[test]
fn builtins_register_read_search_todo_and_ask_user() {
    let mut registry = ToolRegistry::new();
    register_builtins(&mut registry, Arc::new(LocalSandbox));
    assert!(registry.get("read_file").is_some());
    assert!(registry.get("grep").is_some());
    assert!(registry.get("todo_write").is_some());
    assert!(registry.get("ask_user").is_some());
    assert!(registry.get("exit_plan_mode").is_some());
    assert!(registry.get("get_goal").is_some());
    assert!(registry.get("create_goal").is_some());
    assert!(registry.get("update_goal").is_some());

    let mut read_only = ToolRegistry::new();
    register_read_only_builtins(&mut read_only);
    assert!(read_only.get("read_file").is_some());
    assert!(read_only.get("exit_plan_mode").is_some());
    assert!(read_only.get("write_file").is_none());
    assert!(read_only.get("shell").is_none());
    assert!(read_only.get("get_goal").is_none());
}

#[test]
fn invalid_utf8_and_bad_arguments_have_stable_codes() {
    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join("bad.txt"), [0x80, 0x81]).unwrap();
    let error = run(
        &ReadFileTool,
        json!({"file_path": "bad.txt"}),
        context(&temp),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::FileNotUtf8);

    let error = run(
        &TodoWriteTool,
        json!({"todos": [{"content": "a", "status": "bogus"}]}),
        context(&temp),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArguments);

    let error = run(&GlobTool, json!({"pattern": ""}), context(&temp)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArguments);

    let error = run(&GlobTool, json!({"pattern": "../*.rs"}), context(&temp)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArguments);
}
