use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};

use aox_api::{
    AgentStatus, ContentBlock, ConversationView, CoreEvent, Message, SessionId, StreamDelta,
    TokenUsage,
};
use aox_i18n::{I18n, Locale};
use aox_session::{
    Access, NewSessionEvent, SessionEventData, SessionHandle, SessionHeader, SessionStore,
    TurnEndReason,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_tui::app::App;
use aox_tui::screens;
use aox_types::TurnId;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tempfile::TempDir;

fn app() -> App {
    App::new(I18n::new(Locale::EnUs).unwrap())
}

fn long_soak_enabled() -> bool {
    std::env::var("AOX_SOAK_LONG").is_ok_and(|value| value == "1")
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

fn env_duration(name: &str, default_secs: u64) -> Duration {
    Duration::from_secs(env_u64(name, default_secs))
}

fn percent95(samples: &mut [Duration]) -> Duration {
    if samples.is_empty() {
        return Duration::ZERO;
    }
    samples.sort_unstable();
    samples[(samples.len() - 1) * 95 / 100]
}

fn record_latency(samples: &mut Vec<Duration>, latency: Duration) {
    if samples.len() >= 100_000 {
        samples.drain(..50_000);
    }
    samples.push(latency);
}

fn dir_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| {
            let Ok(kind) = entry.file_type() else {
                return 0;
            };
            if kind.is_dir() {
                dir_bytes(&entry.path())
            } else if kind.is_file() {
                entry.metadata().map_or(0, |metadata| metadata.len())
            } else {
                0
            }
        })
        .fold(0u64, u64::saturating_add)
}

#[cfg(target_os = "windows")]
fn rss_bytes() -> Option<u64> {
    let pid = std::process::id();
    let script = format!("(Get-Process -Id {pid}).WorkingSet64");
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(script)
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn rss_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages.saturating_mul(4096))
}

#[cfg(target_os = "macos")]
fn rss_bytes() -> Option<u64> {
    let pid = std::process::id().to_string();
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p"])
        .arg(pid)
        .output()
        .ok()?;
    let kilobytes: u64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    Some(kilobytes.saturating_mul(1024))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn rss_bytes() -> Option<u64> {
    None
}

#[cfg(target_os = "windows")]
fn fd_count() -> Option<u64> {
    let pid = std::process::id();
    let script = format!("(Get-Process -Id {pid}).HandleCount");
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(script)
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn fd_count() -> Option<u64> {
    std::fs::read_dir("/proc/self/fd")
        .ok()
        .map(|entries| entries.count() as u64)
}

#[cfg(target_os = "macos")]
fn fd_count() -> Option<u64> {
    let pid = std::process::id().to_string();
    let output = std::process::Command::new("lsof")
        .arg("-p")
        .arg(pid)
        .output()
        .ok()?;
    let lines = String::from_utf8_lossy(&output.stdout).lines().count();
    Some(lines.saturating_sub(1) as u64)
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn fd_count() -> Option<u64> {
    None
}

#[test]
#[ignore = "soak: run explicitly or in CI with --ignored"]
fn render_soak_keeps_drawing_without_panicking() {
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = app();
    let messages = (0..120)
        .map(|index| {
            let mut message = Message::assistant(format!("soak message {index}"), "mock", "mock-1");
            message.content.push(ContentBlock::Text {
                text: "```rust\nfn soak() -> usize { 1 }\n```".to_string(),
            });
            message
        })
        .collect::<Vec<_>>();
    for round in 0..2_000 {
        app.apply_event(CoreEvent::Conversation(ConversationView {
            session_id: aox_api::SessionId::new(),
            messages: messages.clone().into(),
            status: AgentStatus::Running,
            last_error: None,
            last_turn_end: None,
            queued_inputs: 0,
            usage: TokenUsage::default(),
            tool_cards: std::sync::Arc::new(Vec::new()),
            pending_approval: None,
            pending_question: None,
            goal: None,
        }));
        app.apply_event(CoreEvent::Stream(StreamDelta::Text(format!(
            "delta {round} "
        ))));
        terminal
            .draw(|frame| screens::render(frame, &mut app))
            .unwrap();
        assert!(!terminal.backend().buffer().content.is_empty());
    }
    assert!(app.messages.len() >= 120);
}

#[test]
#[ignore = "soak: 8h headless budget run; set AOX_SOAK_LONG=1 and run it explicitly or in the scheduled soak workflow"]
fn headless_soak_stays_within_budget() {
    if !long_soak_enabled() {
        eprintln!("AOX_SOAK_LONG is not set; skipping the headless soak");
        return;
    }
    let duration = env_duration("AOX_SOAK_HEADLESS_SECS", 8 * 60 * 60);
    let interval = Duration::from_millis(env_u64("AOX_SOAK_INTERVAL_MS", 20));
    let sample_every = Duration::from_secs(env_u64("AOX_SOAK_SAMPLE_SECS", 60));
    let max_rss = env_u64("AOX_SOAK_MAX_RSS_MB", 150).saturating_mul(1024 * 1024);
    let max_disk = env_u64("AOX_SOAK_MAX_DISK_MB", 256).saturating_mul(1024 * 1024);
    let max_fds = env_u64("AOX_SOAK_MAX_FDS", 1024);
    let max_p95 = Duration::from_millis(env_u64("AOX_SOAK_P95_MS", 50));
    const TURNS_PER_SESSION: usize = 256;
    const RETAINED_SESSIONS: usize = 8;

    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let deadline = Instant::now() + duration;
    let mut next_sample = Instant::now() + sample_every;
    let mut session: Option<aox_session_jsonl::JsonlSessionHandle> = None;
    let mut retained = VecDeque::new();
    let mut latencies = Vec::new();
    let mut peak_rss = 0u64;
    let mut peak_disk = 0u64;
    let mut peak_fds = 0u64;
    let mut turns = 0usize;

    while Instant::now() < deadline {
        let started = Instant::now();
        if session.is_none() || turns.is_multiple_of(TURNS_PER_SESSION) {
            if let Some(mut previous) = session.take() {
                previous.close().unwrap();
            }
            let handle = store.create(SessionHeader::new("E:/soak")).unwrap();
            retained.push_back(handle.header().id);
            session = Some(handle);
            while retained.len() > RETAINED_SESSIONS {
                let oldest = retained.pop_front().unwrap();
                // Prune may already have removed a retained session.
                let _ = store.delete(oldest);
            }
        }
        if turns % 512 == 255 {
            let id = session.as_ref().unwrap().header().id;
            if let Some(mut handle) = session.take() {
                handle.close().unwrap();
            }
            let mut forked = store.fork(id).unwrap();
            assert!(!forked.read_all().unwrap().is_empty());
            let forked_id = forked.header().id;
            forked.close().unwrap();
            store.delete(forked_id).unwrap();
            session = Some(store.open(id, Access::Write).unwrap());
        }
        if turns > 0 && turns.is_multiple_of(1024) {
            let keep = session.as_ref().unwrap().header().id;
            store.prune(Some(keep), None, false).unwrap();
        }

        let turn = TurnId::new(turns as u32 + 1);
        {
            let handle = session.as_mut().unwrap();
            handle
                .append(&[
                    NewSessionEvent::new(SessionEventData::TurnStart { turn }),
                    NewSessionEvent::visible(SessionEventData::UserMessage {
                        message: Message::user(format!("soak turn {turns}")),
                    }),
                    NewSessionEvent::visible(SessionEventData::AssistantMessage {
                        turn,
                        step: aox_types::StepId::new(1),
                        message: Message::assistant(
                            format!("soak reply {turns}"),
                            "mock",
                            "mock-1",
                        ),
                        usage: None,
                        interrupted: false,
                    }),
                    NewSessionEvent::new(SessionEventData::TurnEnd {
                        turn,
                        reason: TurnEndReason::Completed,
                    }),
                ])
                .unwrap();
            handle.flush().unwrap();
            if turns.is_multiple_of(64) {
                assert!(!handle.read_all().unwrap().is_empty());
            }
        }
        record_latency(&mut latencies, started.elapsed());
        turns = turns.saturating_add(1);
        std::thread::sleep(interval);

        if Instant::now() >= next_sample {
            if let Some(value) = rss_bytes() {
                peak_rss = peak_rss.max(value);
            }
            peak_disk = peak_disk.max(dir_bytes(&root));
            if let Some(value) = fd_count() {
                peak_fds = peak_fds.max(value);
            }
            next_sample = Instant::now() + sample_every;
        }
    }

    if let Some(mut handle) = session.take() {
        handle.close().unwrap();
    }
    if let Some(value) = rss_bytes() {
        peak_rss = peak_rss.max(value);
    }
    peak_disk = peak_disk.max(dir_bytes(&root));
    if let Some(value) = fd_count() {
        peak_fds = peak_fds.max(value);
    }
    let p95 = percent95(&mut latencies);
    eprintln!(
        "headless soak: turns={turns} duration_s={} p95_ms={} peak_rss_mib={} peak_disk_mib={} peak_fds={peak_fds}",
        duration.as_secs(),
        p95.as_millis(),
        peak_rss / (1024 * 1024),
        peak_disk / (1024 * 1024)
    );
    if peak_rss > 0 {
        assert!(
            peak_rss <= max_rss,
            "headless peak RSS {} MiB exceeds {} MiB",
            peak_rss / (1024 * 1024),
            max_rss / (1024 * 1024)
        );
    } else {
        eprintln!("RSS sampling is unavailable on this host; RSS was not asserted");
    }
    assert!(
        peak_disk <= max_disk,
        "headless peak disk {} MiB exceeds {} MiB",
        peak_disk / (1024 * 1024),
        max_disk / (1024 * 1024)
    );
    if peak_fds > 0 {
        assert!(
            peak_fds <= max_fds,
            "headless peak fd/handle count {peak_fds} exceeds {max_fds}"
        );
    } else {
        eprintln!("fd sampling is unavailable on this host; fd count was not asserted");
    }
    assert!(
        p95 <= max_p95,
        "headless p95 latency {} ms exceeds {} ms",
        p95.as_millis(),
        max_p95.as_millis()
    );
}

#[test]
#[ignore = "soak: 1h TUI budget run; set AOX_SOAK_LONG=1 and run it explicitly or in the scheduled soak workflow"]
fn tui_soak_stays_within_budget() {
    if !long_soak_enabled() {
        eprintln!("AOX_SOAK_LONG is not set; skipping the TUI soak");
        return;
    }
    let duration = env_duration("AOX_SOAK_TUI_SECS", 60 * 60);
    let interval = Duration::from_millis(env_u64("AOX_SOAK_INTERVAL_MS", 5));
    let sample_every = Duration::from_secs(env_u64("AOX_SOAK_SAMPLE_SECS", 60));
    let max_rss = env_u64("AOX_SOAK_MAX_RSS_MB", 150).saturating_mul(1024 * 1024);
    let max_disk = env_u64("AOX_SOAK_MAX_DISK_MB", 256).saturating_mul(1024 * 1024);
    let max_fds = env_u64("AOX_SOAK_MAX_FDS", 1024);
    let max_p95 = Duration::from_millis(env_u64("AOX_SOAK_P95_MS", 100));

    let temp = TempDir::new().unwrap();
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = app();
    let mut messages = (0..120)
        .map(|index| Message::assistant(format!("soak message {index}"), "mock", "mock-1"))
        .collect::<Vec<_>>();
    let deadline = Instant::now() + duration;
    let mut next_sample = Instant::now() + sample_every;
    let mut latencies = Vec::new();
    let mut peak_rss = 0u64;
    let mut peak_disk = 0u64;
    let mut peak_fds = 0u64;
    let mut round = 0usize;

    while Instant::now() < deadline {
        let started = Instant::now();
        if messages.len() >= 160 {
            messages.remove(0);
        }
        let mut message = Message::assistant(format!("soak turn {round}"), "mock", "mock-1");
        message.content.push(ContentBlock::Text {
            text: "```rust\nfn soak() -> usize { 1 }\n```\n\n- one\n- two".to_string(),
        });
        messages.push(message);
        app.apply_event(CoreEvent::Conversation(ConversationView {
            session_id: SessionId::new(),
            messages: messages.clone().into(),
            status: AgentStatus::Running,
            last_error: None,
            last_turn_end: None,
            queued_inputs: 0,
            usage: TokenUsage::default(),
            tool_cards: std::sync::Arc::new(Vec::new()),
            pending_approval: None,
            pending_question: None,
            goal: None,
        }));
        app.apply_event(CoreEvent::Stream(StreamDelta::Text(format!(
            "delta {round} "
        ))));
        terminal
            .draw(|frame| screens::render(frame, &mut app))
            .unwrap();
        assert!(!terminal.backend().buffer().content.is_empty());
        record_latency(&mut latencies, started.elapsed());
        round = round.saturating_add(1);
        std::thread::sleep(interval);

        if Instant::now() >= next_sample {
            if let Some(value) = rss_bytes() {
                peak_rss = peak_rss.max(value);
            }
            peak_disk = peak_disk.max(dir_bytes(temp.path()));
            if let Some(value) = fd_count() {
                peak_fds = peak_fds.max(value);
            }
            next_sample = Instant::now() + sample_every;
        }
    }

    if let Some(value) = rss_bytes() {
        peak_rss = peak_rss.max(value);
    }
    peak_disk = peak_disk.max(dir_bytes(temp.path()));
    if let Some(value) = fd_count() {
        peak_fds = peak_fds.max(value);
    }
    let p95 = percent95(&mut latencies);
    eprintln!(
        "tui soak: frames={round} duration_s={} p95_ms={} peak_rss_mib={} peak_disk_mib={} peak_fds={peak_fds}",
        duration.as_secs(),
        p95.as_millis(),
        peak_rss / (1024 * 1024),
        peak_disk / (1024 * 1024)
    );
    if peak_rss > 0 {
        assert!(
            peak_rss <= max_rss,
            "TUI peak RSS {} MiB exceeds {} MiB",
            peak_rss / (1024 * 1024),
            max_rss / (1024 * 1024)
        );
    } else {
        eprintln!("RSS sampling is unavailable on this host; RSS was not asserted");
    }
    assert!(
        peak_disk <= max_disk,
        "TUI peak disk {} MiB exceeds {} MiB",
        peak_disk / (1024 * 1024),
        max_disk / (1024 * 1024)
    );
    if peak_fds > 0 {
        assert!(
            peak_fds <= max_fds,
            "TUI peak fd/handle count {peak_fds} exceeds {max_fds}"
        );
    } else {
        eprintln!("fd sampling is unavailable on this host; fd count was not asserted");
    }
    assert!(
        p95 <= max_p95,
        "TUI p95 frame latency {} ms exceeds {} ms",
        p95.as_millis(),
        max_p95.as_millis()
    );
    assert!(app.messages.len() >= 120);
}

#[test]
fn short_endurance_soak_exercises_session_turns_and_tui_frames_within_budget() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = app();

    let mut handle = store.create(SessionHeader::new("E:/soak-short")).unwrap();
    let session_id = handle.header().id;
    let mut messages = Vec::new();
    let mut latencies = Vec::new();

    for round in 0..160usize {
        let started = Instant::now();
        let turn = TurnId::new(round as u32 + 1);
        let user = Message::user(format!("turn {round}"));
        let reply = Message::assistant(format!("reply {round}"), "mock", "mock-1");
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::TurnStart { turn }),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: user.clone(),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn,
                    step: aox_types::StepId::new(1),
                    message: reply.clone(),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn,
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();

        if messages.len() >= 120 {
            messages.remove(0);
        }
        messages.push(user);
        messages.push(reply);
        app.apply_event(CoreEvent::Conversation(ConversationView {
            session_id,
            messages: messages.clone().into(),
            status: AgentStatus::Idle,
            last_error: None,
            last_turn_end: None,
            queued_inputs: 0,
            usage: TokenUsage::default(),
            tool_cards: std::sync::Arc::new(Vec::new()),
            pending_approval: None,
            pending_question: None,
            goal: None,
        }));
        terminal
            .draw(|frame| screens::render(frame, &mut app))
            .unwrap();
        record_latency(&mut latencies, started.elapsed());
    }
    handle.close().unwrap();

    let mut reopened = store.open(session_id, Access::Read).unwrap();
    assert_eq!(reopened.read_all().unwrap().len(), 160 * 4);
    let p95 = percent95(&mut latencies);
    assert!(p95 < Duration::from_secs(1), "p95 too slow: {p95:?}");
}
