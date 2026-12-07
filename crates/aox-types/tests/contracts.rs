use aox_types::{
    redact_secrets, AoxError, ContentBlock, ErrorCode, EventSeq, Message, MessageKey, MessageRole,
    PermissionDecision, PermissionMode, SandboxMode, ToolCallId, ToolResult, TurnId,
};

#[test]
fn ids_validate_and_round_trip() {
    assert!(ToolCallId::new("").is_err());
    assert!(ToolCallId::new("call-1").is_ok());
    assert_eq!(TurnId::new(2).next(), TurnId::new(3));
    assert_eq!(EventSeq::new(4).next(), EventSeq::new(5));
}

#[test]
fn tool_results_carry_error_identity() {
    let result = ToolResult::error(
        ToolCallId::new("call-1").unwrap(),
        ErrorCode::ApprovalDenied,
        "denied",
    );
    assert!(result.is_error);
    let error = result.error.unwrap();
    assert_eq!(error.code, "APPROVAL_DENIED");
    assert_eq!(error.error_code(), Some(ErrorCode::ApprovalDenied));
}

#[test]
fn messages_round_trip_with_error_flag() {
    let message = Message::tool_result(ToolResult::error(
        ToolCallId::new("call-1").unwrap(),
        ErrorCode::ApprovalDenied,
        "denied",
    ));
    assert_eq!(message.role, MessageRole::Tool);
    assert!(message.is_error);
    let json = serde_json::to_string(&message).unwrap();
    let decoded: Message = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.id, message.id);
    assert!(decoded.is_error);
}

#[test]
fn permission_decisions_round_trip() {
    for decision in [
        PermissionDecision::allow(),
        PermissionDecision::ask("why"),
        PermissionDecision::deny("no"),
        PermissionDecision::Passthrough,
    ] {
        let json = serde_json::to_string(&decision).unwrap();
        let decoded: PermissionDecision = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, decision);
    }
}

#[test]
fn secrets_are_redacted() {
    let text = "key sk-abcdefghijklmnop password=hunter2";
    let redacted = redact_secrets(text);
    assert!(!redacted.contains("sk-abcdefghijklmnop"));
    assert!(!redacted.contains("hunter2"));
    assert!(redacted.contains("[REDACTED]"));

    let code = "struct Creds { password: String, token: Option<String> }";
    assert_eq!(redact_secrets(code), code);
    let assignment = "password: \"hunter2\"";
    assert!(!redact_secrets(assignment).contains("hunter2"));
    let userinfo = "GET https://alice:hunter2@example.com/path";
    let redacted = redact_secrets(userinfo);
    assert!(!redacted.contains("hunter2"));
    assert!(redacted.contains("https://***@example.com/path"));
}

#[test]
fn content_blocks_can_be_reasoning_or_tool_calls() {
    let reasoning = ContentBlock::reasoning("thinking");
    assert!(matches!(reasoning, ContentBlock::Reasoning { .. }));
    let call = ContentBlock::ToolCall {
        id: ToolCallId::new("call-1").unwrap(),
        name: "echo".to_string(),
        arguments: "{}".to_string(),
    };
    assert!(matches!(call, ContentBlock::ToolCall { .. }));
}

#[test]
fn error_codes_are_stable_and_notices_redact() {
    assert_eq!(ErrorCode::CorePanic.as_str(), "CORE_PANIC");
    assert_eq!(
        serde_json::to_string(&ErrorCode::TurnLimit).unwrap(),
        "\"TURN_LIMIT\""
    );
    let error = AoxError::new(ErrorCode::LlmError, "api_key=hunter2");
    assert_eq!(error.message_key(), MessageKey::ErrorLlm);
    assert!(!error.text().contains("hunter2"));
    assert!(error.text().contains("[REDACTED]"));
}

#[test]
fn permission_mode_accepts_snake_camel_and_kebab_aliases() {
    for (input, expected) in [
        ("\"auto\"", PermissionMode::Auto),
        ("\"default\"", PermissionMode::Default),
        ("\"manual\"", PermissionMode::Default),
        ("\"ask\"", PermissionMode::Default),
        ("\"accept_edits\"", PermissionMode::AcceptEdits),
        ("\"acceptEdits\"", PermissionMode::AcceptEdits),
        ("\"accept-edits\"", PermissionMode::AcceptEdits),
        ("\"plan\"", PermissionMode::Plan),
        ("\"bypass_permissions\"", PermissionMode::BypassPermissions),
        ("\"bypassPermissions\"", PermissionMode::BypassPermissions),
        ("\"bypass-permissions\"", PermissionMode::BypassPermissions),
        ("\"dont_ask\"", PermissionMode::DontAsk),
        ("\"dontAsk\"", PermissionMode::DontAsk),
        ("\"dont-ask\"", PermissionMode::DontAsk),
    ] {
        let parsed: PermissionMode = serde_json::from_str(input).unwrap();
        assert_eq!(parsed, expected, "input {input}");
        assert_eq!(
            PermissionMode::parse(input.trim_matches('"')),
            Some(expected)
        );
    }
    assert_eq!(
        serde_json::to_string(&PermissionMode::BypassPermissions).unwrap(),
        "\"bypass_permissions\""
    );
}

#[test]
fn sandbox_mode_defaults_serializes_and_accepts_aliases() {
    assert_eq!(SandboxMode::default(), SandboxMode::WorkspaceWrite);
    for (input, expected, canonical) in [
        ("\"read_only\"", SandboxMode::ReadOnly, "\"read_only\""),
        ("\"read-only\"", SandboxMode::ReadOnly, "\"read_only\""),
        ("\"readOnly\"", SandboxMode::ReadOnly, "\"read_only\""),
        (
            "\"workspace_write\"",
            SandboxMode::WorkspaceWrite,
            "\"workspace_write\"",
        ),
        (
            "\"workspace-write\"",
            SandboxMode::WorkspaceWrite,
            "\"workspace_write\"",
        ),
        (
            "\"workspaceWrite\"",
            SandboxMode::WorkspaceWrite,
            "\"workspace_write\"",
        ),
        (
            "\"danger_full_access\"",
            SandboxMode::DangerFullAccess,
            "\"danger_full_access\"",
        ),
        (
            "\"danger-full-access\"",
            SandboxMode::DangerFullAccess,
            "\"danger_full_access\"",
        ),
        (
            "\"dangerFullAccess\"",
            SandboxMode::DangerFullAccess,
            "\"danger_full_access\"",
        ),
    ] {
        let parsed: SandboxMode = serde_json::from_str(input).unwrap();
        assert_eq!(parsed, expected, "input {input}");
        assert_eq!(serde_json::to_string(&parsed).unwrap(), canonical);
        assert_eq!(SandboxMode::parse(input.trim_matches('"')), Some(expected));
    }
}
