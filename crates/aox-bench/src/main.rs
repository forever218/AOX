//! Release benchmark harness for AOX. Not shipped with the product package.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aox_session::{
    derive_messages, Access, NewSessionEvent, RequestAssembler, SessionEvent, SessionEventData,
    SessionHandle, SessionHeader, SessionStore, SurfaceCache,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::{Tool, ToolContext, ToolInvocation, ToolScheduler, ToolSpec};
use aox_types::{
    EventSeq, Message, StepId, TokenUsage, ToolCallId, ToolResult, ToolSchema, TurnId,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

const SESSION_EVENTS: usize = 10_000;
const APPEND_EVENTS: usize = 1_000;
const TAIL_EVENTS: usize = 1_000;
const ROUNDS: usize = 5;
const RELATIVE_FLOOR_MS: f64 = 1.0;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut output = None;
    let mut check = None;
    let mut seed = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--output" => {
                index += 1;
                output = args.get(index).map(PathBuf::from);
            }
            "--check" => {
                index += 1;
                check = args.get(index).map(PathBuf::from);
            }
            "--seed-context" => {
                let root = args.get(index + 1).map(PathBuf::from);
                let tokens = args.get(index + 2).and_then(|value| value.parse().ok());
                match (root, tokens) {
                    (Some(root), Some(tokens)) => seed = Some((root, tokens)),
                    _ => {
                        eprintln!("--seed-context requires <root> <tokens>");
                        std::process::exit(2);
                    }
                }
                index += 2;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
        index += 1;
    }

    if let Some((root, tokens)) = seed {
        match seed_context(&root, tokens) {
            Ok(id) => {
                println!("session={id}");
                return;
            }
            Err(error) => {
                eprintln!("seed failed: {error}");
                std::process::exit(1);
            }
        }
    }

    let report = run_report();
    let text = serde_json::to_string_pretty(&report).expect("benchmark report serializes");
    println!("{text}");
    if let Some(path) = output {
        if let Err(error) = std::fs::write(&path, format!("{text}\n")) {
            eprintln!("failed to write {}: {error}", path.display());
            std::process::exit(1);
        }
    }
    if let Some(path) = check {
        match check_baseline(&path, &report) {
            Ok(()) => {}
            Err(error) => {
                eprintln!("benchmark regression: {error}");
                std::process::exit(1);
            }
        }
    }
}

fn run_report() -> Value {
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let startup = measure(ROUNDS, || {
        startup_once().map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let derive = measure(ROUNDS, || {
        derive_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let open = measure(ROUNDS, || {
        open_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let append = measure(ROUNDS, || {
        append_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let cached_append = measure(ROUNDS, || {
        cached_append_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let cached_append_messages = measure(ROUNDS, || {
        cached_append_messages_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let context_estimate = measure(ROUNDS, || {
        context_estimate_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let tool = measure(ROUNDS, || {
        tool_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });
    let request_assembly = measure(ROUNDS, || {
        request_assembly_once(&workspace).map(|duration| duration.as_secs_f64() * 1_000.0)
    });

    json!({
        "format": 1,
        "generated_at_unix_ms": SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis()),
        "target": format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        "metrics": {
            "startup_version_ms": startup,
            "derive_10k_ms": derive,
            "cached_append_10k_ms": cached_append,
            "surface_append_messages_10k_ms": cached_append_messages,
            "context_estimate_10k_ms": context_estimate,
            "session_open_10k_ms": open,
            "append_1k_ms": append,
            "tool_schedule_ms": tool,
            "request_assembly_10k_ms": request_assembly,
        },
    })
}

fn measure(mut rounds: usize, mut action: impl FnMut() -> Option<f64>) -> Option<f64> {
    rounds = rounds.max(1);
    let mut values = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        values.push(action()?);
    }
    values.sort_by(f64::total_cmp);
    Some(values[values.len() / 2])
}

fn seed_context(root: &Path, tokens: u64) -> Result<aox_types::SessionId, String> {
    const CHARS_PER_TOKEN: usize = 4;
    const MESSAGE_CHARS: usize = 2_000;
    let total = usize::try_from(tokens)
        .ok()
        .and_then(|tokens| tokens.checked_mul(CHARS_PER_TOKEN))
        .ok_or_else(|| "token budget overflows usize".to_string())?;
    let messages = total.div_ceil(MESSAGE_CHARS).max(1);
    let store = JsonlSessionStore::new(root);
    let mut handle = store
        .create(SessionHeader::new(root.to_string_lossy()))
        .map_err(|error| error.to_string())?;
    let id = handle.header().id;
    let mut events = Vec::with_capacity(messages);
    for index in 0..messages {
        let body = format!("line {index} ")
            .repeat(MESSAGE_CHARS / format!("line {index} ").len())
            .chars()
            .take(MESSAGE_CHARS)
            .collect::<String>();
        if index % 2 == 0 {
            events.push(NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user(body),
            }));
        } else {
            events.push(NewSessionEvent::visible(
                SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant(body, "bench", "bench"),
                    usage: None,
                    interrupted: false,
                },
            ));
        }
    }
    handle.append(&events).map_err(|error| error.to_string())?;
    handle.flush().map_err(|error| error.to_string())?;
    handle.close().map_err(|error| error.to_string())?;
    Ok(id)
}

fn startup_once() -> Option<Duration> {
    let binary = std::env::current_exe().ok()?.parent()?.join("aox.exe");
    if !binary.is_file() {
        return None;
    }
    let started = Instant::now();
    let status = Command::new(binary)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    status.success().then(|| started.elapsed())
}

fn create_events() -> Vec<NewSessionEvent> {
    let mut events = Vec::with_capacity(SESSION_EVENTS);
    for index in 0..SESSION_EVENTS {
        if index % 2 == 0 {
            events.push(NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user(format!("message {index}")),
            }));
        } else {
            events.push(NewSessionEvent::visible(
                SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant(format!("reply {index}"), "bench", "bench"),
                    usage: None,
                    interrupted: false,
                },
            ));
        }
    }
    events
}

fn create_session(
    workspace: &Path,
) -> Option<(tempfile::TempDir, JsonlSessionStore, aox_types::SessionId)> {
    let temp = tempfile::tempdir_in(workspace).ok()?;
    let store = JsonlSessionStore::new(temp.path());
    let mut handle = store
        .create(SessionHeader::new(workspace.to_string_lossy()))
        .ok()?;
    let id = handle.header().id;
    handle.close().ok()?;
    Some((temp, store, id))
}

fn derive_once(workspace: &Path) -> Option<Duration> {
    let (temp, store, id) = create_session(workspace)?;
    let mut handle = store.open(id, Access::Write).ok()?;
    handle.append(&create_events()).ok()?;
    handle.flush().ok()?;
    let events = handle.read_all().ok()?;
    let started = Instant::now();
    let messages = derive_messages(&events);
    let duration = started.elapsed();
    std::hint::black_box(messages);
    handle.close().ok()?;
    drop(temp);
    Some(duration)
}

fn cached_surface(workspace: &Path) -> Option<SurfaceCache> {
    let (temp, store, id) = create_session(workspace)?;
    let mut handle = store.open(id, Access::Write).ok()?;
    handle.append(&create_events()).ok()?;
    handle.flush().ok()?;
    let events = handle.read_all().ok()?;
    handle.close().ok()?;
    drop(temp);
    SurfaceCache::from_events(&events).ok()
}

fn tail_event(seq: u64) -> SessionEvent {
    SessionEvent::materialize_at(
        NewSessionEvent::visible(SessionEventData::UserMessage {
            message: Message::user("cached tail"),
        }),
        EventSeq::new(seq),
        1_700_000_000_000 + seq as i64,
    )
}

fn cached_append_once(workspace: &Path) -> Option<Duration> {
    let mut cache = cached_surface(workspace)?;
    let tail = (0..TAIL_EVENTS)
        .map(|index| tail_event((SESSION_EVENTS + index) as u64))
        .collect::<Vec<_>>();
    let started = Instant::now();
    for event in &tail {
        cache.apply(event).ok()?;
    }
    let duration = started.elapsed() / u32::try_from(TAIL_EVENTS).ok()?;
    std::hint::black_box(cache.messages());
    Some(duration)
}

/// One cached tail append followed by materializing the message view, which is
/// the per-event work the core observer performs for a view-changing event.
fn cached_append_messages_once(workspace: &Path) -> Option<Duration> {
    let mut cache = cached_surface(workspace)?;
    let event = tail_event(SESSION_EVENTS as u64);
    let started = Instant::now();
    cache.apply(&event).ok()?;
    let messages = cache.messages();
    let duration = started.elapsed();
    std::hint::black_box(messages);
    Some(duration)
}

/// One new request after a cached 10k-event surface: assembly must touch only
/// the appended row and share the existing messages.
fn request_assembly_once(workspace: &Path) -> Option<Duration> {
    let mut cache = cached_surface(workspace)?;
    let mut assembler = RequestAssembler::new();
    assembler.sync(&cache);
    let _ = assembler.messages();
    let event = tail_event(SESSION_EVENTS as u64);
    cache.apply(&event).ok()?;
    let started = Instant::now();
    assembler.sync(&cache);
    let messages = assembler.messages();
    let duration = started.elapsed();
    std::hint::black_box(messages);
    Some(duration)
}

/// One step's context estimate after a cached tail append. The estimator must
/// only pay for the appended row and the anchor lookup.
fn context_estimate_once(workspace: &Path) -> Option<Duration> {
    let mut cache = cached_surface(workspace)?;
    let mut estimator = aox_compact::ContextEstimator::new();
    let usage = Some(TokenUsage {
        input_tokens: SESSION_EVENTS as u64,
        ..TokenUsage::default()
    });
    let anchor = Some(EventSeq::new((SESSION_EVENTS - 1) as u64));
    let tools: &[ToolSchema] = &[];
    estimator.estimate(cache.rows(), usage, anchor, Some("system"), tools);
    let event = tail_event(SESSION_EVENTS as u64);
    cache.apply(&event).ok()?;
    let started = Instant::now();
    let estimate = estimator.estimate(cache.rows(), usage, anchor, Some("system"), tools);
    let duration = started.elapsed();
    std::hint::black_box(estimate);
    Some(duration)
}

fn open_once(workspace: &Path) -> Option<Duration> {
    let (temp, store, id) = create_session(workspace)?;
    let mut seed = store.open(id, Access::Write).ok()?;
    seed.append(&create_events()).ok()?;
    seed.flush().ok()?;
    seed.close().ok()?;
    let started = Instant::now();
    let mut handle = store.open(id, Access::Read).ok()?;
    let events = handle.read_all().ok()?;
    let duration = started.elapsed();
    std::hint::black_box(events);
    handle.close().ok()?;
    drop(temp);
    Some(duration)
}

fn append_once(workspace: &Path) -> Option<Duration> {
    let (temp, store, id) = create_session(workspace)?;
    let mut handle = store.open(id, Access::Write).ok()?;
    let events = create_events();
    let events = &events[..APPEND_EVENTS];
    let started = Instant::now();
    handle.append(events).ok()?;
    handle.flush().ok()?;
    let duration = started.elapsed();
    handle.close().ok()?;
    drop(temp);
    Some(duration)
}

struct EchoTool;

impl Tool for EchoTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "echo",
                "benchmark echo",
                json!({"type": "object", "additionalProperties": true}),
            ),
            true,
        )
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, aox_tools::ToolError>> {
        Box::pin(async move { Ok(ToolResult::text(context.call_id, "ok", false)) })
    }
}

fn tool_once(workspace: &Path) -> Option<Duration> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let scheduler = ToolScheduler::new(2);
    let invocation = ToolInvocation::new(
        Arc::new(EchoTool),
        json!({}),
        ToolContext::new(ToolCallId::new("bench").ok()?, workspace),
    );
    let started = Instant::now();
    let results = runtime.block_on(scheduler.run(vec![invocation], CancellationToken::new()));
    let duration = started.elapsed();
    std::hint::black_box(results);
    Some(duration)
}

fn check_baseline(path: &Path, current: &Value) -> Result<(), String> {
    let baseline: Value = serde_json::from_str(
        &std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?,
    )
    .map_err(|error| format!("{}: {error}", path.display()))?;
    let Some(metrics) = current.get("metrics").and_then(Value::as_object) else {
        return Err("current report has no metrics".to_string());
    };
    let Some(old_metrics) = baseline.get("metrics").and_then(Value::as_object) else {
        return Err("baseline has no metrics".to_string());
    };
    for name in [
        "cached_append_10k_ms",
        "surface_append_messages_10k_ms",
        "context_estimate_10k_ms",
        "request_assembly_10k_ms",
    ] {
        let Some(current) = metrics.get(name).and_then(Value::as_f64) else {
            return Err(format!("current report has no {name}"));
        };
        if current > 5.0 {
            return Err(format!(
                "{name}: {current:.3} ms exceeds the 5 ms cached-derive budget"
            ));
        }
    }
    let tolerance = std::env::var("AOX_BENCH_TOLERANCE")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(1.2)
        .clamp(1.0, 10.0);
    for (name, value) in metrics {
        if !matches!(
            name.as_str(),
            "derive_10k_ms"
                | "cached_append_10k_ms"
                | "surface_append_messages_10k_ms"
                | "context_estimate_10k_ms"
                | "request_assembly_10k_ms"
                | "session_open_10k_ms"
                | "append_1k_ms"
        ) {
            continue;
        }
        let Some(current) = value.as_f64() else {
            continue;
        };
        let Some(old) = old_metrics.get(name).and_then(Value::as_f64) else {
            continue;
        };
        // Sub-millisecond deltas are timer and scheduler noise; the absolute
        // cached-derive budgets are the guard for those fast paths.
        if old > 0.0 && current > old * tolerance && current > old + RELATIVE_FLOOR_MS {
            return Err(format!(
                "{name}: {current:.3} ms vs baseline {old:.3} ms (tolerance {tolerance:.2}x)"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(extra: Value) -> Value {
        let mut metrics = serde_json::Map::new();
        metrics.insert("cached_append_10k_ms".to_string(), json!(0.000065));
        metrics.insert("surface_append_messages_10k_ms".to_string(), json!(1.0));
        metrics.insert("context_estimate_10k_ms".to_string(), json!(0.03));
        metrics.insert("request_assembly_10k_ms".to_string(), json!(0.1));
        metrics.insert("derive_10k_ms".to_string(), json!(1.0));
        if let Some(extra) = extra.as_object() {
            for (name, value) in extra {
                metrics.insert(name.clone(), value.clone());
            }
        }
        json!({"metrics": Value::Object(metrics)})
    }

    fn check(baseline: Value, current: Value) -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baseline.json");
        std::fs::write(&path, serde_json::to_vec(&baseline).unwrap()).unwrap();
        check_baseline(&path, &current)
    }

    #[test]
    fn relative_checks_ignore_sub_millisecond_jitter() {
        let result = check(
            report(json!({})),
            report(json!({"cached_append_10k_ms": 0.0005})),
        );
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn relative_checks_reject_millisecond_regressions() {
        let result = check(report(json!({})), report(json!({"derive_10k_ms": 3.0})));
        assert!(result.is_err());
    }
}
