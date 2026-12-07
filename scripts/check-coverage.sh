#!/usr/bin/env bash
# Enforces the AOX coverage policy against cargo-llvm-cov JSON output.
#
# Usage: scripts/check-coverage.sh [coverage.json]
#
# Environment:
#   AOX_COVERAGE_REQUIRE_BRANCH=1  enforce branch targets; the report must come
#                                  from a nightly `cargo llvm-cov --branch` run.
#   AOX_COVERAGE_WARN_ONLY=1       report violations without a nonzero exit.
#   PYTHON                         override the Python interpreter.
#
# Policy (line / branch), measured ratchet for V2:
#   - every library crate floor:           60% / 75%
#   - aox-policy, aox-session-jsonl,
#     aox-sandbox:                         85% / 75%
#   - crates/aox-session-jsonl/src/recovery.rs: 90% / 75%
#   - approval*.rs in aox-policy/api/mcp:  80% / 75%
#   - whole workspace:                     75% / 75%
# The original V2 target was per-crate 85% and high-risk 90%; those remain
# below-target warnings (printed as `target`) until tests raise the baseline.
# Branch data requires a nightly `cargo llvm-cov --branch` run; the CI branch
# job is advisory in V2.
#
# Binary-only crates and the aox-gui P6 skeleton are reported as skipped.
# Coverage includes test sources, matching cargo-llvm-cov's default output.
set -euo pipefail

json_path="${1:-target/coverage.json}"
require_branch="${AOX_COVERAGE_REQUIRE_BRANCH:-0}"
warn_only="${AOX_COVERAGE_WARN_ONLY:-0}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ ! -f "$json_path" ]; then
    echo "error: coverage JSON not found: $json_path" >&2
    exit 2
fi

if [ -z "${PYTHON:-}" ]; then
    for candidate in python3 python; do
        if command -v "$candidate" >/dev/null 2>&1 \
            && "$candidate" -c 'import sys' >/dev/null 2>&1; then
            PYTHON="$candidate"
            break
        fi
    done
fi
if [ -z "${PYTHON:-}" ] || ! "$PYTHON" -c 'import sys' >/dev/null 2>&1; then
    echo "error: a working python3 or python is required to parse coverage JSON" >&2
    exit 2
fi

"$PYTHON" - "$json_path" "$root" "$require_branch" "$warn_only" <<'PY'
import glob
import json
import os
import sys

json_path, root, require_branch, warn_only = (
    sys.argv[1],
    sys.argv[2],
    sys.argv[3] == "1",
    sys.argv[4] == "1",
)

DEFAULT_LINE = 60.0
DEFAULT_BRANCH = 75.0
HIGH_RISK_LINE = 85.0
WORKSPACE_LINE = 75.0
WORKSPACE_BRANCH = 75.0
TARGET_LINE = 85.0
HIGH_RISK_FILE_LINE = 90.0
APPROVAL_LINE = 80.0

HIGH_RISK_CRATES = {"aox-policy", "aox-session-jsonl", "aox-sandbox"}
HIGH_RISK_FILES = {"crates/aox-session-jsonl/src/recovery.rs"}
APPROVAL_CRATES = {"aox-policy", "aox-api", "aox-mcp"}
EXEMPT_CRATES = {
    "aox-gui": "P6 egui skeleton is not a product surface",
    "aox-gui-tauri": "Excluded placeholder skeleton",
}


def percent(covered, count):
    return 100.0 if count == 0 else covered * 100.0 / count


def totals(summary, key):
    item = summary.get(key) or {}
    count = int(item.get("count") or 0)
    covered = int(item.get("covered") or 0)
    return count, covered


def normalize(filename):
    return filename.replace("\\", "/")


def relative_crate_path(filename):
    normalized = normalize(filename)
    if normalized.startswith("crates/"):
        return normalized
    marker = "/crates/"
    index = normalized.find(marker)
    if index < 0:
        return None
    return normalized[index + 1:]


def crate_of(filename):
    relative = relative_crate_path(filename)
    if relative is None:
        return None
    return relative.split("/", 2)[1]


try:
    with open(json_path, encoding="utf-8") as handle:
        report = json.load(handle)
except (OSError, ValueError) as error:
    print(f"error: cannot read {json_path}: {error}")
    sys.exit(2)

files = {}
for unit in report.get("data") or []:
    for entry in unit.get("files") or []:
        name = normalize(entry.get("filename") or "")
        if not name:
            continue
        files[name] = entry.get("summary") or {}

if not files:
    print(f"error: {json_path} contains no file coverage; did the test run produce profiles?")
    sys.exit(1)

expected = {}
for manifest in sorted(glob.glob(os.path.join(root, "crates", "*", "Cargo.toml"))):
    crate = os.path.basename(os.path.dirname(manifest))
    lib = os.path.join(os.path.dirname(manifest), "src", "lib.rs")
    if not os.path.isfile(lib):
        continue
    expected[crate] = os.path.dirname(manifest)

failures = []
notes = []

crates = {}
for name, summary in files.items():
    crate = crate_of(name)
    if crate is None:
        continue
    entry = crates.setdefault(crate, {"lines": 0, "line_covered": 0, "branches": 0, "branch_covered": 0, "files": 0})
    count, covered = totals(summary, "lines")
    entry["lines"] += count
    entry["line_covered"] += covered
    count, covered = totals(summary, "branches")
    entry["branches"] += count
    entry["branch_covered"] += covered
    entry["files"] += 1

checked = 0
for crate in sorted(expected):
    if crate in EXEMPT_CRATES:
        notes.append(f"skipped {crate}: {EXEMPT_CRATES[crate]}")
        continue
    entry = crates.get(crate)
    if entry is None or entry["lines"] == 0:
        failures.append(f"{crate}: no line coverage data in the report")
        continue
    checked += 1
    line_pct = percent(entry["line_covered"], entry["lines"])
    line_floor = HIGH_RISK_LINE if crate in HIGH_RISK_CRATES else DEFAULT_LINE
    status = "ok" if line_pct >= line_floor else "FAIL"
    print(f"crate {crate}: lines {line_pct:.2f}% (>= {line_floor:.2f}%) {status}")
    if line_pct < line_floor:
        failures.append(f"{crate}: line coverage {line_pct:.2f}% is below {line_floor:.2f}%")
    elif line_pct < TARGET_LINE:
        notes.append(f"{crate}: line coverage {line_pct:.2f}% is below the {TARGET_LINE:.2f}% target")
    if require_branch and entry["branches"] == 0:
        print(f"crate {crate}: branches n/a (no branch regions)")
    elif require_branch:
        branch_pct = percent(entry["branch_covered"], entry["branches"])
        status = "ok" if branch_pct >= DEFAULT_BRANCH else "FAIL"
        print(f"crate {crate}: branches {branch_pct:.2f}% (>= {DEFAULT_BRANCH:.2f}%) {status}")
        if branch_pct < DEFAULT_BRANCH:
            failures.append(f"{crate}: branch coverage {branch_pct:.2f}% is below {DEFAULT_BRANCH:.2f}%")

by_relative = {}
for name, summary in files.items():
    relative = relative_crate_path(name)
    if relative is not None:
        by_relative[relative] = summary

for name in sorted(HIGH_RISK_FILES):
    summary = by_relative.get(name)
    if summary is None:
        failures.append(f"{name}: high-risk file missing from the coverage report")
        continue
    count, covered = totals(summary, "lines")
    line_pct = percent(covered, count)
    status = "ok" if line_pct >= HIGH_RISK_FILE_LINE else "FAIL"
    print(f"file {name}: lines {line_pct:.2f}% (>= {HIGH_RISK_FILE_LINE:.2f}%) {status}")
    if line_pct < HIGH_RISK_FILE_LINE:
        failures.append(f"{name}: line coverage {line_pct:.2f}% is below {HIGH_RISK_FILE_LINE:.2f}%")
    if require_branch:
        count, covered = totals(summary, "branches")
        if count == 0:
            print(f"file {name}: branches n/a (no branch regions)")
        else:
            branch_pct = percent(covered, count)
            status = "ok" if branch_pct >= DEFAULT_BRANCH else "FAIL"
            print(f"file {name}: branches {branch_pct:.2f}% (>= {DEFAULT_BRANCH:.2f}%) {status}")
            if branch_pct < DEFAULT_BRANCH:
                failures.append(f"{name}: branch coverage {branch_pct:.2f}% is below {DEFAULT_BRANCH:.2f}%")

for name, summary in sorted(files.items()):
    crate = crate_of(name)
    if crate not in APPROVAL_CRATES:
        continue
    base = os.path.basename(name)
    if not base.startswith("approval"):
        continue
    count, covered = totals(summary, "lines")
    line_pct = percent(covered, count)
    status = "ok" if line_pct >= APPROVAL_LINE else "FAIL"
    print(f"file {name}: approvals lines {line_pct:.2f}% (>= {APPROVAL_LINE:.2f}%) {status}")
    if line_pct < APPROVAL_LINE:
        failures.append(f"{name}: approval line coverage {line_pct:.2f}% is below {APPROVAL_LINE:.2f}%")
    if require_branch:
        count, covered = totals(summary, "branches")
        if count > 0:
            branch_pct = percent(covered, count)
            if branch_pct < DEFAULT_BRANCH:
                failures.append(f"{name}: approval branch coverage {branch_pct:.2f}% is below {DEFAULT_BRANCH:.2f}%")

workspace_lines = sum(entry["lines"] for entry in crates.values())
workspace_line_covered = sum(entry["line_covered"] for entry in crates.values())
workspace_line_pct = percent(workspace_line_covered, workspace_lines)
status = "ok" if workspace_line_pct >= WORKSPACE_LINE else "FAIL"
print(f"workspace: lines {workspace_line_pct:.2f}% (>= {WORKSPACE_LINE:.2f}%) {status}")
if workspace_line_pct < WORKSPACE_LINE:
    failures.append(f"workspace: line coverage {workspace_line_pct:.2f}% is below {WORKSPACE_LINE:.2f}%")

if require_branch:
    workspace_branches = sum(entry["branches"] for entry in crates.values())
    workspace_branch_covered = sum(entry["branch_covered"] for entry in crates.values())
    if workspace_branches == 0:
        failures.append("workspace: the report has no branch data; use nightly cargo llvm-cov --branch")
    else:
        workspace_branch_pct = percent(workspace_branch_covered, workspace_branches)
        status = "ok" if workspace_branch_pct >= WORKSPACE_BRANCH else "FAIL"
        print(f"workspace: branches {workspace_branch_pct:.2f}% (>= {WORKSPACE_BRANCH:.2f}%) {status}")
        if workspace_branch_pct < WORKSPACE_BRANCH:
            failures.append(f"workspace: branch coverage {workspace_branch_pct:.2f}% is below {WORKSPACE_BRANCH:.2f}%")

for note in notes:
    print(note)

if failures:
    for failure in failures:
        print(f"::error::coverage: {failure}")
    print(f"FAIL: {len(failures)} coverage violation(s)")
    sys.exit(0 if warn_only else 1)

print(f"PASS: {checked} crates checked")
PY
