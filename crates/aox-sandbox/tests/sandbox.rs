use std::path::PathBuf;

use aox_sandbox::{
    reject_unenforceable, ConfinedArgv, Enforcement, LocalSandbox, NetworkPolicy, ReadPolicy,
    RunnerFailureRule, SandboxDimension, SandboxError, SandboxExecutionPolicy, SandboxMode,
    SandboxOutcome, SandboxProvider, UnavailableSandbox,
};
use aox_types::SessionId;

fn argv() -> Vec<String> {
    vec!["echo".to_string(), "hi".to_string()]
}

#[test]
fn the_execution_policy_carries_session_roots_and_dimensions() {
    let session = SessionId::new();
    let policy = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, ".")
        .with_roots(vec![PathBuf::from("/extra")])
        .with_session(Some(session))
        .with_read(ReadPolicy::WorkspaceOnly)
        .with_network(NetworkPolicy::Deny);
    assert_eq!(policy.mode, SandboxMode::WorkspaceWrite);
    assert_eq!(policy.additional_roots, vec![PathBuf::from("/extra")]);
    assert_eq!(policy.session, Some(session));
    assert_eq!(policy.read, ReadPolicy::WorkspaceOnly);
    assert_eq!(policy.network, NetworkPolicy::Deny);
    let defaults = SandboxExecutionPolicy::new(SandboxMode::ReadOnly, ".");
    assert_eq!(defaults.session, None);
    assert_eq!(defaults.read, ReadPolicy::Unrestricted);
    assert_eq!(defaults.network, NetworkPolicy::Unconfined);
}

#[test]
fn unenforceable_dimensions_fail_closed_before_spawning() {
    let policy = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, ".")
        .with_network(NetworkPolicy::Deny);
    assert_eq!(
        reject_unenforceable(&policy),
        Err(SandboxError::UnsupportedDimension("network"))
    );
    let policy = SandboxExecutionPolicy::new(SandboxMode::WorkspaceWrite, ".")
        .with_read(ReadPolicy::WorkspaceOnly);
    assert_eq!(
        reject_unenforceable(&policy),
        Err(SandboxError::UnsupportedDimension("read"))
    );
}

#[test]
fn local_sandbox_fails_closed_for_confined_modes() {
    let sandbox = LocalSandbox;
    for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
        let policy = SandboxExecutionPolicy::new(mode, ".");
        assert_eq!(
            sandbox.confine(&argv(), &policy),
            Err(SandboxError::Unavailable)
        );
    }
}

#[test]
fn local_sandbox_allows_only_explicit_danger_full_access() {
    let sandbox = LocalSandbox;
    let policy = SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, ".");
    let confined = sandbox.confine(&argv(), &policy).unwrap();
    assert_eq!(confined.argv, argv());
    assert_eq!(confined.enforcement, Enforcement::Full);
    assert!(confined.unenforced.is_empty());
    assert_eq!(
        sandbox.confine(&[], &policy),
        Err(SandboxError::InvalidArgv("empty command".to_string()))
    );
}

#[test]
fn local_sandbox_refuses_restrictions_it_cannot_enforce() {
    let sandbox = LocalSandbox;
    for (read, network, expected) in [
        (ReadPolicy::WorkspaceOnly, NetworkPolicy::Unconfined, "read"),
        (ReadPolicy::Unrestricted, NetworkPolicy::Deny, "network"),
    ] {
        let policy = SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, ".")
            .with_read(read)
            .with_network(network);
        assert_eq!(
            sandbox.confine(&argv(), &policy),
            Err(SandboxError::UnsupportedDimension(expected))
        );
        assert_eq!(
            sandbox.confine_stdio(&argv(), &policy),
            Err(SandboxError::UnsupportedDimension(expected))
        );
    }
}

#[test]
fn unavailable_sandbox_never_confines() {
    let policy = SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, ".");
    assert_eq!(
        UnavailableSandbox.confine(&["echo".to_string()], &policy),
        Err(SandboxError::Unavailable)
    );
    assert_eq!(
        UnavailableSandbox.confine_stdio(&["echo".to_string()], &policy),
        Err(SandboxError::Unavailable)
    );
}

#[test]
fn classification_prefers_runner_failure_then_denial() {
    let confined = ConfinedArgv {
        argv: Vec::new(),
        enforcement: Enforcement::Partial,
        unenforced: Vec::new(),
        denial_signatures: vec!["operation not permitted".to_string()],
        runner_failure_rules: vec![RunnerFailureRule {
            exit_codes: vec![127],
            fatal_signatures: vec!["sandbox runner missing".to_string()],
            informational_lines: vec!["sandbox runner missing: informational".to_string()],
        }],
    };
    assert_eq!(confined.classify(Some(0), ""), SandboxOutcome::Allowed);
    assert_eq!(
        confined.classify(Some(127), "sandbox runner missing: broken"),
        SandboxOutcome::RunnerFailure
    );
    assert_eq!(
        confined.classify(Some(1), "sandbox runner missing: broken"),
        SandboxOutcome::Unknown,
        "a non-matching exit code gates the runner rule out"
    );
    assert_eq!(
        confined.classify(
            Some(127),
            "sandbox runner missing: informational
operation not permitted"
        ),
        SandboxOutcome::Denied,
        "informational lines are excluded before fatal matching"
    );
    assert_eq!(
        confined.classify(Some(1), "operation not permitted"),
        SandboxOutcome::Denied
    );
    assert_eq!(confined.classify(Some(1), "other"), SandboxOutcome::Unknown);
    assert_eq!(
        confined.classify(None, "sandbox runner missing: broken"),
        SandboxOutcome::Unknown,
        "a signal-only exit never proves runner failure"
    );
}

#[test]
fn confined_modes_fail_closed_without_a_backend() {
    let providers: [&dyn SandboxProvider; 2] = [&LocalSandbox, &UnavailableSandbox];
    for provider in providers {
        for mode in [SandboxMode::ReadOnly, SandboxMode::WorkspaceWrite] {
            let policy = SandboxExecutionPolicy::new(mode, ".");
            assert_eq!(
                provider.confine(&argv(), &policy),
                Err(SandboxError::Unavailable),
                "{} must refuse {mode:?}",
                provider.name()
            );
            assert_eq!(
                provider.confine_stdio(&argv(), &policy),
                Err(SandboxError::Unavailable)
            );
        }
    }
    let danger = SandboxExecutionPolicy::new(SandboxMode::DangerFullAccess, ".");
    assert!(LocalSandbox.confine(&argv(), &danger).is_ok());
    assert_eq!(
        UnavailableSandbox.confine(&argv(), &danger),
        Err(SandboxError::Unavailable)
    );
}

#[test]
fn the_provider_matrix_is_explicit_about_every_mode_and_dimension() {
    let providers: [&dyn SandboxProvider; 2] = [&LocalSandbox, &UnavailableSandbox];
    for provider in providers {
        for mode in [
            SandboxMode::ReadOnly,
            SandboxMode::WorkspaceWrite,
            SandboxMode::DangerFullAccess,
        ] {
            for (read, network) in [
                (ReadPolicy::Unrestricted, NetworkPolicy::Unconfined),
                (ReadPolicy::WorkspaceOnly, NetworkPolicy::Unconfined),
                (ReadPolicy::Unrestricted, NetworkPolicy::Deny),
            ] {
                let policy = SandboxExecutionPolicy::new(mode, ".")
                    .with_read(read)
                    .with_network(network);
                let result = provider.confine(&argv(), &policy);
                if provider.name() == "unavailable" {
                    assert_eq!(result, Err(SandboxError::Unavailable));
                    continue;
                }
                let restricted =
                    read == ReadPolicy::WorkspaceOnly || network == NetworkPolicy::Deny;
                if restricted {
                    assert_eq!(
                        result,
                        Err(SandboxError::UnsupportedDimension(
                            if read == ReadPolicy::WorkspaceOnly {
                                "read"
                            } else {
                                "network"
                            }
                        )),
                        "{} {mode:?}",
                        provider.name()
                    );
                } else if mode == SandboxMode::DangerFullAccess && provider.name() == "portable" {
                    assert!(result.is_ok());
                } else {
                    assert_eq!(
                        result,
                        Err(SandboxError::Unavailable),
                        "{} {mode:?}",
                        provider.name()
                    );
                }
            }
        }
    }
}

#[test]
fn dimensions_render_stable_names() {
    assert_eq!(SandboxDimension::Read.as_str(), "read");
    assert_eq!(SandboxDimension::Network.as_str(), "network");
    assert_eq!(SandboxDimension::Ipc.as_str(), "ipc");
}
