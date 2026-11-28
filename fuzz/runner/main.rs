//! Deterministic fixed-budget mutation runner for hosts without libFuzzer.
#![forbid(unsafe_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

use aox_session::{NewSessionEvent, SessionEvent, SessionEventData};
use aox_types::{EventSeq, Message, StepId, TurnId};

const MAX_INPUT: usize = 4096;
const DEFAULT_ITERATIONS: usize = 50_000;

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
    let jsonl = run_target(
        "jsonl_event",
        &event_seeds(),
        iterations,
        &mut rng,
        aox_fuzz::parse_event,
    );
    let policy = run_target(
        "policy_rule",
        &rule_seeds(),
        iterations,
        &mut rng,
        aox_fuzz::parse_rule,
    );
    let crashes = jsonl + policy;
    println!(
        "total: iterations={} crashes={crashes} elapsed_ms={}",
        iterations.saturating_mul(2),
        started.elapsed().as_millis()
    );
    if crashes > 0 {
        std::process::exit(1);
    }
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
