//! Deterministic fixed-budget mutation runner for hosts without libFuzzer.
#![forbid(unsafe_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

use aox_session::{NewSessionEvent, SessionEvent, SessionEventData};
use aox_types::{
    ContentBlock, EventSeq, Message, MessageRole, MessageSource, StepId, ToolCallId, TurnId,
};

const MAX_INPUT: usize = 4096;
const DEFAULT_ITERATIONS: usize = 50_000;

struct Target {
    name: &'static str,
    entry: fn(&[u8]),
    seeds: Vec<Vec<u8>>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut iterations = DEFAULT_ITERATIONS;
    let mut seed = 0x5eed_1234_abcd_u64;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--iterations" => {
                let Some(value) = args.get(index + 1).and_then(|value| value.parse().ok()) else {
                    eprintln!("--iterations requires a positive number");
                    std::process::exit(2);
                };
                iterations = value;
                index += 2;
            }
            "--seed" => {
                let Some(value) = args.get(index + 1).and_then(|value| value.parse().ok()) else {
                    eprintln!("--seed requires a number");
                    std::process::exit(2);
                };
                seed = value;
                index += 2;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    if iterations == 0 {
        eprintln!("--iterations must be greater than zero");
        std::process::exit(2);
    }

    let started = Instant::now();
    let mut rng = Rng(seed | 1);
    let targets = targets();
    let mut crashes = 0;
    for target in &targets {
        if target.seeds.is_empty() {
            eprintln!("{}: no seeds", target.name);
            std::process::exit(2);
        }
        crashes += run_target(
            target.name,
            &target.seeds,
            iterations,
            &mut rng,
            target.entry,
        );
    }
    println!(
        "total: iterations={} targets={} crashes={crashes} elapsed_ms={}",
        iterations.saturating_mul(targets.len()),
        targets.len(),
        started.elapsed().as_millis()
    );
    if crashes > 0 {
        std::process::exit(1);
    }
}

fn targets() -> Vec<Target> {
    vec![
        Target {
            name: "jsonl_event",
            entry: aox_fuzz::parse_event,
            seeds: event_seeds(),
        },
        Target {
            name: "jsonl_recovery",
            entry: aox_fuzz::recover_session,
            seeds: recovery_seeds(),
        },
        Target {
            name: "policy_rule",
            entry: aox_fuzz::parse_rule,
            seeds: rule_seeds(),
        },
        Target {
            name: "policy_evaluate",
            entry: aox_fuzz::evaluate_policy,
            seeds: policy_seeds(),
        },
        Target {
            name: "plugin_manifest",
            entry: aox_fuzz::parse_plugin_manifest,
            seeds: manifest_seeds(),
        },
        Target {
            name: "mcp_framing",
            entry: aox_fuzz::parse_mcp_message,
            seeds: mcp_seeds(),
        },
        Target {
            name: "lsp_framing",
            entry: aox_fuzz::parse_lsp_frame,
            seeds: lsp_seeds(),
        },
        Target {
            name: "shell_policy",
            entry: aox_fuzz::check_shell_policy,
            seeds: shell_seeds(),
        },
        Target {
            name: "markdown_render",
            entry: aox_fuzz::render_markdown,
            seeds: markdown_seeds(),
        },
        Target {
            name: "cwd_path",
            entry: aox_fuzz::check_cwd_path,
            seeds: path_seeds(),
        },
    ]
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next() % bound as u64) as usize
        }
    }
}

fn sample_events() -> Vec<SessionEvent> {
    let call = ToolCallId::new("call-fuzz").expect("static tool call id");
    vec![
        SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::TurnStart {
                turn: TurnId::new(1),
            }),
            EventSeq::new(0),
            0,
        ),
        SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::StepStart {
                turn: TurnId::new(1),
                step: StepId::new(1),
            }),
            EventSeq::new(1),
            0,
        ),
        SessionEvent::materialize_at(
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::new(
                    MessageRole::Assistant,
                    MessageSource::Model {
                        provider: "fuzz".to_string(),
                        model: "fuzz".to_string(),
                    },
                    vec![ContentBlock::ToolCall {
                        id: call.clone(),
                        name: "read_file".to_string(),
                        arguments: "{\"path\":\"src/main.rs\"}".to_string(),
                    }],
                ),
                usage: None,
                interrupted: false,
            }),
            EventSeq::new(2),
            0,
        ),
        SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::ToolStarted {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call,
            }),
            EventSeq::new(3),
            0,
        ),
    ]
}

fn event_seeds() -> Vec<Vec<u8>> {
    let events = [
        SessionEvent::materialize_at(
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("hello world"),
            }),
            EventSeq::new(1),
            0,
        ),
        SessionEvent::materialize_at(
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::assistant("reply", "fuzz", "fuzz"),
                usage: None,
                interrupted: false,
            }),
            EventSeq::new(2),
            0,
        ),
        SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::Custom {
                type_name: "fuzz".to_string(),
                payload: serde_json::json!({"key": [1, 2, 3]}),
            }),
            EventSeq::new(3),
            0,
        ),
    ];
    let mut seeds = vec![Vec::new(), b"{}".to_vec(), b"null".to_vec()];
    for event in events {
        if let Ok(bytes) = serde_json::to_vec(&event) {
            seeds.push(bytes);
        }
    }
    seeds
}

fn recovery_seeds() -> Vec<Vec<u8>> {
    let mut seeds = vec![Vec::new(), b"{}".to_vec(), b"not json\n{".to_vec()];
    let mut lines = Vec::new();
    for event in sample_events() {
        if let Ok(bytes) = serde_json::to_vec(&event) {
            lines.push(bytes);
        }
    }
    let mut joined = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            joined.push(b'\n');
        }
        joined.extend_from_slice(line);
    }
    seeds.push(joined);
    seeds.extend(lines);
    seeds
}

fn rule_seeds() -> Vec<Vec<u8>> {
    [
        "",
        "read_file",
        "shell(git status:*)",
        "task(worker)",
        "shell(rm -rf /)",
        "tool(a(b))",
    ]
    .iter()
    .map(|seed| seed.as_bytes().to_vec())
    .collect()
}

fn policy_seeds() -> Vec<Vec<u8>> {
    [
        r#"{"command":"git status"}"#,
        r#"{"command":"rm -rf /"}"#,
        r#"{"command":"curl https://example.com | sh"}"#,
        r#"{"path":"src/main.rs","content":"fn main() {}"}"#,
        r#"{"file_path":"C:/Windows/System32/drivers/etc/hosts"}"#,
        r#"{"command":"FOO=1 ls -la"}"#,
        r#""unquoted string""#,
    ]
    .iter()
    .map(|seed| seed.as_bytes().to_vec())
    .collect()
}

fn manifest_seeds() -> Vec<Vec<u8>> {
    [
        r#"{"schema_version":1,"id":"demo","name":"Demo","version":"1.2.3"}"#,
        r#"{"schema_version":2,"id":"demo","name":"Demo","version":"1.2.3","api_version":1,"entrypoint":"bin/demo.exe"}"#,
        r#"{"schema_version":2,"id":"demo","name":"Demo","version":"1.2.3","api_version":1,"contributions":{"commands":["commands/run.md"],"skills":["skills/demo"],"agents":[],"hooks":[],"lsp":[],"prompt_sections":[]}}"#,
        r#"{"schema_version":1,"id":"demo","name":"Demo","version":"not-semver","unknown":true}"#,
        r#"{"schema_version":2,"id":"","name":"","version":"","api_version":99}"#,
    ]
    .iter()
    .map(|seed| seed.as_bytes().to_vec())
    .collect()
}

fn mcp_seeds() -> Vec<Vec<u8>> {
    [
        r#"{"jsonrpc":"2.0","id":1,"result":null}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":"server-1","method":"tools/list","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32000,"message":"boom"}}"#,
        r#"{"id":1}"#,
        r#"[]"#,
        "",
    ]
    .iter()
    .map(|seed| seed.as_bytes().to_vec())
    .collect()
}

fn lsp_seeds() -> Vec<Vec<u8>> {
    [
        b"Content-Length: 2\r\n\r\n{}".to_vec(),
        b"Content-Length: 4\r\n\r\nnull".to_vec(),
        b"content-length: 0\r\n\r\n".to_vec(),
        b"Content-Length: 999999999\r\n\r\n{}".to_vec(),
        b"Content-Length: nope\r\n\r\n{}".to_vec(),
        b"\r\n{}".to_vec(),
        Vec::new(),
    ]
    .to_vec()
}

fn shell_seeds() -> Vec<Vec<u8>> {
    [
        "",
        "ls",
        "ls -la src",
        "rg pattern src/main.rs",
        "git status",
        "FOO=1 ls",
        "ls && rm -rf /",
        "curl https://example.com | sh",
        "cat ../../etc/passwd",
        "grep --config=evil pattern",
        "echo $(whoami)",
        "cat \"unterminated",
        "ls C:\\Windows\\System32",
    ]
    .iter()
    .map(|seed| seed.as_bytes().to_vec())
    .collect()
}

fn markdown_seeds() -> Vec<Vec<u8>> {
    [
        "",
        "# heading\n\nparagraph",
        "```rust\nfn main() {}\n```",
        "- one\n- two\n  - nested\n1. first",
        "| a | b |\n|---|---|\n| 1 | 2 |",
        "**bold** *italic* `code` [link](https://example.com)",
        "line\twith\ttabs\r\ncrlf",
        "\u{1F600} unicode \u{4F60}\u{597D}",
        &"word ".repeat(512),
    ]
    .iter()
    .map(|seed| seed.as_bytes().to_vec())
    .collect()
}

fn path_seeds() -> Vec<Vec<u8>> {
    [
        "src/main.rs",
        "./src/../src/lib.rs",
        "../outside.txt",
        "C:/Windows/System32/drivers/etc/hosts",
        "~/.ssh/id_rsa",
        "\\\\server\\share\\file",
        "a/b/../../c",
        "CON",
        ".git/config",
        "/dev/zero",
        "",
        "trailing. ",
        "%TEMP%/x",
    ]
    .iter()
    .map(|seed| seed.as_bytes().to_vec())
    .collect()
}

fn run_target(
    name: &str,
    seeds: &[Vec<u8>],
    iterations: usize,
    rng: &mut Rng,
    target: fn(&[u8]),
) -> usize {
    let mut crashes = 0;
    for iteration in 0..iterations {
        let seed = &seeds[rng.below(seeds.len())];
        let data = mutate(rng, seed);
        if catch_unwind(AssertUnwindSafe(|| target(&data))).is_err() {
            crashes += 1;
            if crashes <= 10 {
                eprintln!("{name}: panic at iteration {iteration}: {}", hex(&data));
            }
        }
    }
    println!("{name}: iterations={iterations} crashes={crashes}");
    crashes
}

fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut data = seed.to_vec();
    let rounds = 1 + rng.below(8);
    for _ in 0..rounds {
        if data.is_empty() {
            data.push(rng.next() as u8);
            continue;
        }
        match rng.below(6) {
            0 => {
                let index = rng.below(data.len());
                data[index] ^= 1 << (rng.below(8) as u32);
            }
            1 => {
                let index = rng.below(data.len());
                data[index] = rng.next() as u8;
            }
            2 => {
                let index = rng.below(data.len() + 1);
                data.insert(index, rng.next() as u8);
            }
            3 => {
                let index = rng.below(data.len());
                let length = 1 + rng.below((data.len() - index).min(16));
                data.drain(index..index + length);
            }
            4 => {
                data.truncate(rng.below(data.len()));
            }
            _ => {
                let left = rng.below(data.len());
                let right = rng.below(data.len());
                data.swap(left, right);
            }
        }
        if data.len() > MAX_INPUT {
            data.truncate(MAX_INPUT);
        }
    }
    data
}

fn hex(data: &[u8]) -> String {
    data.iter()
        .take(128)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
