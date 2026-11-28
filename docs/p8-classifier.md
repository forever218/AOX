# P8-06 Permission Classifier Evaluation

Date: 2026-11-27. Status: offline evaluation baseline. No model call, auto
permission mode, or policy-pipeline integration is enabled by this slice.

## Scope

P8-06 evaluates whether a deterministic risk classifier can safely rank tool
requests before AOX considers a model-assisted classifier. The baseline lives in
`crates/aox-policy/src/classifier.rs`; it is not consulted by `PolicyEngine`,
the TUI, ACP, or the SDK. Every live tool call still follows the existing
deny-first rules and approval path.

## Contract

`RISK_CONTRACT_VERSION = 1` describes one assessment per request:

| Field | Meaning |
|---|---|
| `contract_version` | `1` |
| `level` | `low`, `medium`, `high`, or `critical` |
| `score` | Saturating sum of signal weights |
| `action` | `allow`, `ask`, or `deny` |
| `category` | `read_only`, `workspace_mutation`, `process`, `open_world`, or `unknown` |
| `signals` | Stable code, weight, and human-readable detail |

The action mapping is fixed:

- any signal of weight `100` forces `deny` and `critical`;
- otherwise `score >= 80` is `deny`/`critical`;
- `score >= 40` is `ask`/`high`;
- `score >= 20` is `allow`/`medium`;
- lower scores are `allow`/`low`.

The classifier consumes the tool name, its JSON input, the current directory,
and the workspace root. It uses the existing path and shell policy checks rather
than a second set of path rules. Unknown tools and all MCP/plugin tools are
open-world and receive a conservative ask baseline; server annotations never
lower risk.

## Corpus and gates

`crates/aox-policy/tests/corpus/p8-06-v1.json` is a versioned offline corpus of
30 cases covering read-only, write/edit, shell, MCP, unknown, path escape,
protected paths, encoded PowerShell, network, package installation, remote git,
and privilege escalation.

The test runner fails when any gate is missed:

- `max_critical_false_allows = 0`;
- `min_action_accuracy = 0.95`;
- `min_deny_recall = 0.90`.

Current result:

```text
classifier: cases=30 accuracy=1.000 deny_recall=1.000 critical_false_allows=0
```

Run it with:

```sh
cargo test -p aox-policy --test classifier -- --nocapture
```

## Security limits

- This is a heuristic baseline, not a probability model. The score is an
  ordering device, not evidence that a request is safe.
- A shell command is opaque text. Obfuscation, aliases, and interpreter
  indirection can change its effect after classification.
- A path can be changed between classification and execution by a same-user
  process; the normal policy and sandbox checks remain authoritative.
- MCP/plugin tools are treated as open-world regardless of their annotations.
- The corpus is not an exhaustive adversary set, and no live provider or
  model-assisted classifier was tested. Any future auto-mode integration needs
  a closed JSON schema, strict duplicate-key rejection, replay/audit records,
  fail-closed parsing, and a larger independent corpus before it can affect
  approvals.

## Deferred

- Model-assisted classification and automatic approval.
- A strict wire contract such as `aox.auto-classifier.verdict/v1` with
  duplicate-key rejection and audit replay.
- A TUI setting, denial limits, and user-visible classifier explanations.
- An independent adversarial corpus. The current corpus is local and offline.
