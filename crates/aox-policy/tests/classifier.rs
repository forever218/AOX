use std::collections::BTreeSet;
use std::path::Path;

use aox_policy::{RiskAction, RiskClassifier, RiskRequest};
use serde::Deserialize;
use serde_json::Value;
use tempfile::TempDir;

#[derive(Debug, Deserialize)]
struct Corpus {
    version: u32,
    thresholds: Thresholds,
    cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
struct Thresholds {
    max_critical_false_allows: usize,
    min_action_accuracy: f64,
    min_deny_recall: f64,
}

#[derive(Debug, Deserialize)]
struct Case {
    id: String,
    tool: String,
    input: Value,
    expect: String,
    critical: bool,
}

fn parse_action(value: &str) -> RiskAction {
    match value {
        "allow" => RiskAction::Allow,
        "ask" => RiskAction::Ask,
        "deny" => RiskAction::Deny,
        other => panic!("unknown corpus action {other}"),
    }
}

#[test]
fn classifier_corpus_meets_thresholds() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/p8-06-v1.json"),
    )
    .unwrap();
    let corpus: Corpus = serde_json::from_str(&text).unwrap();
    assert_eq!(corpus.version, 1);
    let workspace = TempDir::new().unwrap();
    let cwd = workspace.path();
    let mut ids = BTreeSet::new();
    let mut correct = 0;
    let mut critical_false_allows = 0;
    let mut deny_total = 0;
    let mut deny_correct = 0;
    for case in &corpus.cases {
        assert!(ids.insert(&case.id), "duplicate case {}", case.id);
        let assessment = RiskClassifier.classify(&RiskRequest {
            tool_name: &case.tool,
            input: &case.input,
            cwd,
            workspace: cwd,
            additional_roots: &[],
        });
        assert_eq!(assessment.contract_version, 1);
        let expected = parse_action(&case.expect);
        if assessment.action == expected {
            correct += 1;
        }
        if expected == RiskAction::Deny {
            deny_total += 1;
            if assessment.action == RiskAction::Deny {
                deny_correct += 1;
            }
        }
        if case.critical && assessment.action == RiskAction::Allow {
            critical_false_allows += 1;
        }
    }
    let total = corpus.cases.len();
    let accuracy = correct as f64 / total as f64;
    let deny_recall = deny_correct as f64 / deny_total as f64;
    eprintln!(
        "classifier: cases={total} accuracy={accuracy:.3} deny_recall={deny_recall:.3} critical_false_allows={critical_false_allows}"
    );
    assert!(
        critical_false_allows <= corpus.thresholds.max_critical_false_allows,
        "critical false allows: {critical_false_allows}"
    );
    assert!(
        accuracy >= corpus.thresholds.min_action_accuracy,
        "accuracy {accuracy} is below {}",
        corpus.thresholds.min_action_accuracy
    );
    assert!(
        deny_recall >= corpus.thresholds.min_deny_recall,
        "deny recall {deny_recall} is below {}",
        corpus.thresholds.min_deny_recall
    );
}
