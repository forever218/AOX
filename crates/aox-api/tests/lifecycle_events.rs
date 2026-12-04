use aox_api::{CoreHandle, CoreSettings};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::{ScheduleCreateRequest, ScheduleTargetRequest, ScheduleTiming, SessionId};
use tempfile::TempDir;

#[tokio::test]
async fn schedule_and_team_lifecycle_events_reach_the_session_log() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let team = aox_team::TeamHandle::new();
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        team: Some(team.clone()),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    let target = SessionId::new();
    core.schedule()
        .create(
            ScheduleCreateRequest {
                title: "Check".to_string(),
                prompt: "Check the deploy.".to_string(),
                timing: ScheduleTiming::After {
                    after_seconds: 3_600,
                },
                target: Some(ScheduleTargetRequest::Session { session_id: target }),
            },
            Some(id),
        )
        .unwrap();
    team.add("t1", "Subject", "Description", &[]).unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let events = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap()
        .read_all()
        .unwrap();
    let kinds = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::Custom { type_name, .. } => Some(type_name.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(kinds.contains(&"aox.schedule"), "{kinds:?}");
    assert!(kinds.contains(&"aox.team"), "{kinds:?}");
}
