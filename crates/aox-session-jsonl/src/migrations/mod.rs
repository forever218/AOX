//! Adjacent session-format migrations. A step owns exactly one vN -> vN+1 edge
//! and transforms raw event objects, so a removed or renamed event type is
//! still readable before the target schema validates it.

use std::path::Path;

use aox_session::{SessionHeader, StoreError, CURRENT_FORMAT_VERSION};
use serde_json::Value;

#[cfg(test)]
mod v0_to_v1;
mod v1_to_v2;
mod v2_to_v3;
mod v3_to_v4;
mod v4_to_v5;

/// One migration edge. A step must preserve the event count, order, and
/// sequence numbers because surface ranges reference them.
#[derive(Clone)]
pub(crate) struct MigrationStep {
    pub(crate) name: &'static str,
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) apply: fn(&mut SessionHeader, &mut [Value]) -> Result<(), String>,
}

impl std::fmt::Debug for MigrationStep {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MigrationStep")
            .field("name", &self.name)
            .field("from", &self.from)
            .field("to", &self.to)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Migrations {
    steps: Vec<MigrationStep>,
}

impl Migrations {
    pub(crate) fn production() -> Self {
        // v0_to_v1 stays test-only: v0 was never released.
        Self::new(vec![
            v1_to_v2::step(),
            v2_to_v3::step(),
            v3_to_v4::step(),
            v4_to_v5::step(),
        ])
    }

    fn new(steps: Vec<MigrationStep>) -> Self {
        let mut edges = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for step in &steps {
            assert!(
                step.from < CURRENT_FORMAT_VERSION,
                "migration {} does not lead to a released version",
                step.name
            );
            assert_eq!(
                step.to,
                step.from.saturating_add(1),
                "migration {} is not adjacent",
                step.name
            );
            assert!(
                edges.insert(step.from),
                "duplicate migration from v{}",
                step.from
            );
            assert!(names.insert(step.name), "duplicate migration name");
        }
        Self { steps }
    }

    #[cfg(test)]
    pub(crate) fn test_only() -> Self {
        Self::new(vec![
            v0_to_v1::step(),
            v1_to_v2::step(),
            v2_to_v3::step(),
            v3_to_v4::step(),
            v4_to_v5::step(),
        ])
    }

    /// Refuses a future format and an older format without a complete adjacent
    /// chain before any event is read or written.
    pub(crate) fn ensure_supported(&self, version: u32, path: &Path) -> Result<(), StoreError> {
        if version > CURRENT_FORMAT_VERSION {
            return Err(StoreError::FutureFormat {
                version,
                current: CURRENT_FORMAT_VERSION,
                path: path.to_path_buf(),
            });
        }
        let mut cursor = version;
        while cursor < CURRENT_FORMAT_VERSION {
            let Some(step) = self.step_from(cursor) else {
                return Err(StoreError::NoMigrationPath {
                    version,
                    current: CURRENT_FORMAT_VERSION,
                    path: path.to_path_buf(),
                });
            };
            cursor = step.to;
        }
        Ok(())
    }

    /// Applies every adjacent step in order. The slice signature prevents a
    /// step from adding or removing events, and the sequence check prevents
    /// renumbering or reordering; surface ranges and compaction summaries
    /// reference absolute sequences and cannot be remapped here.
    pub(crate) fn migrate(
        &self,
        header: &mut SessionHeader,
        events: &mut [Value],
        path: &Path,
    ) -> Result<(), StoreError> {
        while header.version < CURRENT_FORMAT_VERSION {
            let from = header.version;
            let Some(step) = self.step_from(from) else {
                return Err(StoreError::NoMigrationPath {
                    version: from,
                    current: CURRENT_FORMAT_VERSION,
                    path: path.to_path_buf(),
                });
            };
            if step.to != from.saturating_add(1) {
                return Err(StoreError::Migration {
                    from,
                    to: step.to,
                    message: format!("migration {} is not adjacent", step.name),
                    path: path.to_path_buf(),
                });
            }
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (step.apply)(header, events)
            })) {
                Ok(Ok(())) => {}
                Ok(Err(message)) => {
                    return Err(StoreError::Migration {
                        from,
                        to: step.to,
                        message,
                        path: path.to_path_buf(),
                    });
                }
                Err(_) => {
                    return Err(StoreError::Migration {
                        from,
                        to: step.to,
                        message: "migration step panicked".to_string(),
                        path: path.to_path_buf(),
                    });
                }
            }
            for (index, event) in events.iter().enumerate() {
                if event.get("seq").and_then(Value::as_u64) != u64::try_from(index).ok() {
                    return Err(StoreError::Migration {
                        from,
                        to: step.to,
                        message: format!("step changed the event sequence at index {index}"),
                        path: path.to_path_buf(),
                    });
                }
            }
            header.version = step.to;
        }
        Ok(())
    }

    fn step_from(&self, version: u32) -> Option<&MigrationStep> {
        self.steps.iter().find(|step| step.from == version)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use aox_session::{
        Access, SessionEventData, SessionHandle, SessionHeader, SessionStore, StoreError,
        CURRENT_FORMAT_VERSION,
    };
    use aox_types::SessionId;

    use super::*;
    use crate::JsonlSessionStore;

    const ID: &str = "0190a5c2-0000-7000-8000-000000000001";
    const HEADER: &str = include_str!("../../tests/fixtures/migrations/v0_to_v1/header.json");
    const EVENTS: &str = include_str!("../../tests/fixtures/migrations/v0_to_v1/events.v0.jsonl");

    fn current_events_file() -> String {
        crate::events_filename(CURRENT_FORMAT_VERSION)
    }

    fn fixture_store() -> (
        tempfile::TempDir,
        JsonlSessionStore,
        SessionId,
        std::path::PathBuf,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sessions");
        let id = ID.parse::<SessionId>().unwrap();
        let dir = root.join(id.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("header.json"), HEADER).unwrap();
        fs::write(dir.join("events.v0.jsonl"), EVENTS).unwrap();
        let store = JsonlSessionStore::with_migrations(&root, Migrations::test_only());
        (temp, store, id, dir)
    }

    #[test]
    fn released_fixture_migrates_before_resume_and_keeps_the_source() {
        let (_temp, store, id, dir) = fixture_store();
        let source = fs::read(dir.join("events.v0.jsonl")).unwrap();
        assert!(matches!(
            store.open(id, Access::Read),
            Err(StoreError::MigrationRequired { version: 0, .. })
        ));
        assert_eq!(store.header(id).unwrap().version, 0);
        let mut handle = store.open(id, Access::Write).unwrap();
        assert_eq!(handle.header().version, CURRENT_FORMAT_VERSION);
        let expected = current_events_file();
        assert_eq!(
            handle.path().file_name().and_then(|name| name.to_str()),
            Some(expected.as_str())
        );
        let events = handle.read_all().unwrap();
        assert_eq!(events.len(), 3);
        assert!(matches!(
            &events[1].data,
            SessionEventData::UserMessage { message } if message.text() == "legacy hello"
        ));
        handle
            .append(&[aox_session::NewSessionEvent::new(
                SessionEventData::TurnEnd {
                    turn: aox_types::TurnId::new(1),
                    reason: aox_session::TurnEndReason::Completed,
                },
            )])
            .unwrap();
        assert_eq!(handle.next_seq(), aox_types::EventSeq::new(4));
        handle.close().unwrap();

        assert_eq!(fs::read(dir.join("events.v0.jsonl")).unwrap(), source);
        let header: SessionHeader =
            serde_json::from_str(&fs::read_to_string(dir.join("header.json")).unwrap()).unwrap();
        assert_eq!(header.version, CURRENT_FORMAT_VERSION);
        assert!(!dir.join("header.json.tmp").exists());
        assert!(!dir.join(format!("{}.tmp", current_events_file())).exists());

        let mut reopened = store.open(id, Access::Write).unwrap();
        assert_eq!(reopened.read_all().unwrap().len(), 4);
        reopened.close().unwrap();
        assert_eq!(fs::read(dir.join("events.v0.jsonl")).unwrap(), source);
    }

    #[test]
    fn released_v1_session_migrates_to_v2_with_its_events_unchanged() {
        const V1_HEADER: &str =
            include_str!("../../tests/fixtures/migrations/v1_to_v2/header.json");
        const V1_EVENTS: &str =
            include_str!("../../tests/fixtures/migrations/v1_to_v2/events.v1.jsonl");
        const V1_ID: &str = "0190a5c2-0000-7000-8000-000000000011";
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sessions");
        let id = V1_ID.parse::<SessionId>().unwrap();
        let dir = root.join(V1_ID);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("header.json"), V1_HEADER).unwrap();
        fs::write(dir.join("events.jsonl"), V1_EVENTS).unwrap();
        let store = JsonlSessionStore::with_migrations(&root, Migrations::production());

        assert!(matches!(
            store.open(id, Access::Read),
            Err(StoreError::MigrationRequired { version: 1, .. })
        ));
        let mut handle = store.open(id, Access::Write).unwrap();
        assert_eq!(handle.header().version, CURRENT_FORMAT_VERSION);
        let events = handle.read_all().unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(
            events
                .iter()
                .map(|event| event.seq.get())
                .collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert!(matches!(
            &events[1].data,
            SessionEventData::UserMessage { message } if message.text() == "v1 hello"
        ));
        assert_eq!(
            aox_session::session_working_directory(handle.header(), &events),
            "E:/fixture"
        );
        assert_eq!(
            handle.path().file_name().and_then(|name| name.to_str()),
            Some(current_events_file().as_str())
        );
        handle.close().unwrap();
        assert_eq!(
            fs::read(dir.join("events.jsonl")).unwrap(),
            V1_EVENTS.as_bytes()
        );
    }

    #[test]
    fn a_failing_step_leaves_the_source_authoritative() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sessions");
        let id = ID.parse::<SessionId>().unwrap();
        let dir = root.join(id.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("header.json"), HEADER).unwrap();
        fs::write(
            dir.join("events.v0.jsonl"),
            "{\"seq\":0,\"time\":1,\"data\":{\"type\":\"text_message\",\"data\":\"broken\"}}\n",
        )
        .unwrap();
        let store = JsonlSessionStore::with_migrations(&root, Migrations::test_only());
        let error = match store.open(id, Access::Write) {
            Ok(_) => panic!("migration unexpectedly succeeded"),
            Err(error) => error,
        };
        assert!(
            matches!(
                &error,
                StoreError::Migration { from: 0, to: 1, message, .. }
                    if message.contains("not an object")
            ),
            "{error}"
        );
        let header: SessionHeader =
            serde_json::from_str(&fs::read_to_string(dir.join("header.json")).unwrap()).unwrap();
        assert_eq!(header.version, 0);
        assert!(!dir.join(current_events_file()).exists());
    }

    #[test]
    fn a_torn_tail_is_left_out_of_the_new_generation() {
        let (_temp, store, id, dir) = fixture_store();
        let mut source = fs::read(dir.join("events.v0.jsonl")).unwrap();
        source.extend_from_slice(b"{\"seq\":3,\"time\":");
        fs::write(dir.join("events.v0.jsonl"), &source).unwrap();

        let mut handle = store.open(id, Access::Write).unwrap();
        assert_eq!(handle.read_all().unwrap().len(), 3);
        handle.close().unwrap();
        assert_eq!(fs::read(dir.join("events.v0.jsonl")).unwrap(), source);
        let target = fs::read_to_string(dir.join(current_events_file())).unwrap();
        assert!(!target.contains("\"seq\":3"));
    }

    #[test]
    fn invalid_migrated_output_leaves_the_source_authoritative() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sessions");
        let id = ID.parse::<SessionId>().unwrap();
        let dir = root.join(id.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("header.json"), HEADER).unwrap();
        fs::write(
            dir.join("events.v0.jsonl"),
            "{\"seq\":0,\"time\":1,\"data\":{\"type\":\"mystery\",\"data\":{}}}\n",
        )
        .unwrap();
        let store = JsonlSessionStore::with_migrations(&root, Migrations::test_only());
        let error = match store.open(id, Access::Write) {
            Ok(_) => panic!("invalid migration unexpectedly succeeded"),
            Err(error) => error,
        };
        assert!(
            matches!(
                &error,
                StoreError::Migration { from: 0, to, message, .. }
                    if *to == CURRENT_FORMAT_VERSION
                        && message.contains("migrated events are invalid")
            ),
            "{error}"
        );
        let header: SessionHeader =
            serde_json::from_str(&fs::read_to_string(dir.join("header.json")).unwrap()).unwrap();
        assert_eq!(header.version, 0);
        assert!(!dir.join(current_events_file()).exists());
        assert!(!dir.join(format!("{}.tmp", current_events_file())).exists());
    }

    #[test]
    fn fork_migrates_the_source_and_preserves_its_generation() {
        let (_temp, store, id, dir) = fixture_store();
        let source = fs::read(dir.join("events.v0.jsonl")).unwrap();
        let mut fork = store.fork(id).unwrap();
        assert_eq!(fork.header().parent, Some(id));
        assert!(fork.read_all().unwrap().len() >= 3);
        fork.close().unwrap();
        assert_eq!(fs::read(dir.join("events.v0.jsonl")).unwrap(), source);
        assert!(dir.join(current_events_file()).exists());
        let summary = store
            .list()
            .unwrap()
            .into_iter()
            .find(|summary| summary.id == id)
            .unwrap();
        assert_eq!(summary.format_version, CURRENT_FORMAT_VERSION);
    }

    #[test]
    fn an_orphan_target_is_adopted_only_when_it_matches() {
        let (_temp, store, id, dir) = fixture_store();
        {
            let mut handle = store.open(id, Access::Write).unwrap();
            assert_eq!(handle.read_all().unwrap().len(), 3);
            handle.close().unwrap();
        }
        // Simulate a crash after the target rename but before the header commit.
        let header_path = dir.join("header.json");
        let mut header: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&header_path).unwrap()).unwrap();
        header["version"] = serde_json::json!(0);
        fs::write(&header_path, serde_json::to_string_pretty(&header).unwrap()).unwrap();
        let source = fs::read(dir.join("events.v0.jsonl")).unwrap();
        let mut handle = store.open(id, Access::Write).unwrap();
        assert_eq!(handle.read_all().unwrap().len(), 3);
        handle.close().unwrap();
        assert_eq!(fs::read(dir.join("events.v0.jsonl")).unwrap(), source);
        let header: SessionHeader =
            serde_json::from_str(&fs::read_to_string(&header_path).unwrap()).unwrap();
        assert_eq!(header.version, CURRENT_FORMAT_VERSION);
    }

    #[test]
    fn an_ignorable_row_passes_through_a_migration() {
        let (_temp, store, id, dir) = fixture_store();
        let mut source = fs::read_to_string(dir.join("events.v0.jsonl")).unwrap();
        source.push_str(
            "{\"seq\":3,\"time\":1700000000003,\"ignorable\":true,\"data\":{\"type\":\"future_event\",\"data\":{}}}
",
        );
        fs::write(dir.join("events.v0.jsonl"), &source).unwrap();
        let mut handle = store.open(id, Access::Write).unwrap();
        assert_eq!(handle.read_all().unwrap().len(), 3);
        handle.close().unwrap();
        let target = fs::read_to_string(dir.join(current_events_file())).unwrap();
        assert!(target.contains("\"type\":\"future_event\""));
        assert!(target.contains("\"seq\":3"));
        assert_eq!(
            fs::read_to_string(dir.join("events.v0.jsonl")).unwrap(),
            source
        );
    }

    #[test]
    fn a_step_cannot_change_the_sequences() {
        fn renumber_first(_header: &mut SessionHeader, events: &mut [Value]) -> Result<(), String> {
            events[0]["seq"] = Value::from(99);
            Ok(())
        }
        let migrations = Migrations::new(vec![MigrationStep {
            name: "renumber_first",
            from: 0,
            to: 1,
            apply: renumber_first,
        }]);
        let mut header: SessionHeader = serde_json::from_str(HEADER).unwrap();
        let mut events: Vec<Value> = EVENTS
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let error = migrations
            .migrate(&mut header, &mut events, Path::new("fixture"))
            .unwrap_err();
        assert!(
            matches!(
                &error,
                StoreError::Migration { from: 0, to: 1, message, .. }
                    if message.contains("event sequence")
            ),
            "{error}"
        );
        assert_eq!(header.version, 0);
    }

    #[test]
    fn a_panicking_step_fails_closed() {
        fn boom(_header: &mut SessionHeader, _events: &mut [Value]) -> Result<(), String> {
            panic!("boom");
        }
        let migrations = Migrations::new(vec![MigrationStep {
            name: "boom",
            from: 0,
            to: 1,
            apply: boom,
        }]);
        let mut header: SessionHeader = serde_json::from_str(HEADER).unwrap();
        let mut events: Vec<Value> = EVENTS
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let error = migrations
            .migrate(&mut header, &mut events, Path::new("fixture"))
            .unwrap_err();
        assert!(
            matches!(
                &error,
                StoreError::Migration { from: 0, to: 1, message, .. }
                    if message.contains("panicked")
            ),
            "{error}"
        );
        assert_eq!(header.version, 0);
    }

    #[test]
    #[should_panic(expected = "is not adjacent")]
    fn a_non_adjacent_step_is_rejected_at_construction() {
        fn noop(_header: &mut SessionHeader, _events: &mut [Value]) -> Result<(), String> {
            Ok(())
        }
        let _ = Migrations::new(vec![MigrationStep {
            name: "skip",
            from: 0,
            to: 2,
            apply: noop,
        }]);
    }

    #[test]
    fn missing_and_future_versions_fail_closed() {
        let production = Migrations::production();
        let path = Path::new("session");
        assert!(matches!(
            production.ensure_supported(0, path),
            Err(StoreError::NoMigrationPath {
                version: 0,
                current: CURRENT_FORMAT_VERSION,
                ..
            })
        ));
        assert!(matches!(
            production.ensure_supported(CURRENT_FORMAT_VERSION + 1, path),
            Err(StoreError::FutureFormat {
                version,
                current: CURRENT_FORMAT_VERSION,
                ..
            }) if version == CURRENT_FORMAT_VERSION + 1
        ));
        for version in 1..=CURRENT_FORMAT_VERSION {
            assert!(production.ensure_supported(version, path).is_ok());
        }
    }
}
