use aox_sandbox::{
    ConfinedArgv, Enforcement, LocalSandbox, SandboxError, SandboxMode, SandboxOutcome,
    SandboxPolicy, SandboxProvider, UnavailableSandbox,
};

#[test]
fn local_sandbox_fails_closed_for_confined_modes() {
    let sandbox = LocalSandbox;
    let argv = vec!["echo".to_string(), "hi".to_string()];
    for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
        let policy = SandboxPolicy::new(mode, ".");
        assert_eq!(
            sandbox.confine(&argv, &policy),
            Err(SandboxError::Unavailable)
        );
    }
}

#[test]
fn local_sandbox_allows_only_explicit_danger_full_access() {
    let sandbox = LocalSandbox;
    let argv = vec!["echo".to_string(), "hi".to_string()];
    let policy = SandboxPolicy::new(SandboxMode::DangerFullAccess, ".");
    let confined = sandbox.confine(&argv, &policy).unwrap();
    assert_eq!(confined.argv, argv);
    assert_eq!(confined.enforcement, Enforcement::Full);
    assert_eq!(
        sandbox.confine(&[], &policy),
        Err(SandboxError::InvalidArgv("empty command".to_string()))
    );
}

#[test]
fn unavailable_sandbox_never_confines() {
    let policy = SandboxPolicy::new(SandboxMode::DangerFullAccess, ".");
    assert_eq!(
        UnavailableSandbox.confine(&["echo".to_string()], &policy),
        Err(SandboxError::Unavailable)
    );
}

#[test]
fn classification_prefers_runner_failure_then_denial() {
    let confined = ConfinedArgv {
        argv: Vec::new(),
        enforcement: Enforcement::Partial,
        denial_signatures: vec!["operation not permitted".to_string()],
        runner_failure_rules: vec!["sandbox runner missing".to_string()],
    };
    assert_eq!(confined.classify(Some(0), ""), SandboxOutcome::Allowed);
    assert_eq!(
        confined.classify(Some(127), "sandbox runner missing: operation not permitted"),
        SandboxOutcome::RunnerFailure
    );
    assert_eq!(
        confined.classify(Some(1), "operation not permitted"),
        SandboxOutcome::Denied
    );
    assert_eq!(confined.classify(Some(1), "other"), SandboxOutcome::Unknown);
}
