use std::time::Duration;

use aox_api::{AgentStatus, CoreEvent, CoreHandle, CoreSettings, MessageRole};
use tempfile::TempDir;

/// Opt-in live provider check. Never runs by default because it spends tokens
/// and sends a prompt to the configured service. `AOX_LIVE_BASE_URL` supports
/// any OpenAI- or Anthropic-compatible endpoint.
#[tokio::test]
#[ignore = "requires AOX_LIVE_PROVIDER, AOX_LIVE_MODEL, and a provider API key"]
async fn live_provider_completes_a_turn() {
    let provider = std::env::var("AOX_LIVE_PROVIDER").expect("AOX_LIVE_PROVIDER");
    let model = std::env::var("AOX_LIVE_MODEL").expect("AOX_LIVE_MODEL");
    let key_env = std::env::var("AOX_LIVE_KEY_ENV").ok();
    let base_url = std::env::var("AOX_LIVE_BASE_URL").ok();
    let workspace = TempDir::new().unwrap();
    let settings = CoreSettings {
        provider,
        model,
        base_url,
        api_key_env: key_env,
        workspace: workspace.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        workspace.path().join("sessions"),
        None,
        workspace.path().to_string_lossy(),
        &settings,
    )
    .unwrap();
    let mut events = core.subscribe();
    core.submit("Reply with the single word AOX.").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut messages = std::sync::Arc::new(Vec::new());
    let mut complete = false;
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("provider event timeout")
            .expect("provider event channel");
        if let CoreEvent::Conversation(view) = event {
            messages = view.messages;
            if view.status == AgentStatus::Idle && messages.len() >= 2 {
                assert!(view.last_error.is_none(), "{:?}", view.last_error);
                complete = true;
                break;
            }
        }
    }
    assert!(complete, "provider did not complete a turn in 60 s");
    assert!(messages.iter().any(|message| {
        message.role == MessageRole::Assistant && !message.text().trim().is_empty()
    }));
    core.shutdown().unwrap();
}
