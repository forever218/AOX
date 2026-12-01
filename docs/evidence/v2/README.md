# V2 Evidence

Status 2026-12-01: local gate evidence exists at
[gates/2026-12-01-18a655d5bbdf/README.md](gates/2026-12-01-18a655d5bbdf/README.md).
The external audit, external-author plugin, hosted-provider, and release tracks
remain `BLOCKED` or `NOT DONE`; see
[../../real-world-verification.md](../../real-world-verification.md). This
README defines how evidence is named, redacted, stored, and re-run.

## Purpose and truth rule

V2-46 requires dated, reproducible evidence for:

1. an independent human audit of Auto-default and cwd switching;
2. an external-author plugin install with grants, digest binding, disable, and
   uninstall;
3. a hosted provider run with a tool call, approval, resume,
   unreachable-endpoint retry, and redaction;
4. a re-run on V2 HEAD.

A record is `DONE` only when it contains real dates, a clean commit, exact
commands, observed outputs, and artifact hashes. `BLOCKED`, `FAIL`, and
`TODO` are valid and honest states. Never invent a run ID, auditor, provider,
model, plugin author, request ID, timestamp, or hash. A record that still
contains `<placeholders>` is `DRAFT` or `BLOCKED`, never `DONE`.

## Layout

```text
docs/evidence/v2/
  README.md
  audit/<YYYY-MM-DD>-<commit12>/
  plugin/<YYYY-MM-DD>-<commit12>-<plugin-id>/
  provider/<YYYY-MM-DD>-<commit12>-<provider>-<model-id>/
  gates/<YYYY-MM-DD>-<commit12>/
  ci/<run-id>/
  release/<tag>/
```

Create a new directory for every run; never rewrite or overwrite an earlier
run. A re-run gets a new date and commit. Use absolute paths only inside
commands captured in artifacts; convert them to `<run-root>/...` in prose when
the home directory or user name would be exposed.

## Naming

```text
<YYYY-MM-DDTHHMMSSZ>-<track>-<subject>-<commit12>-<sequence>.<ext>
```

Examples are written as placeholders, not as real evidence:

```text
<YYYY-MM-DDTHHMMSSZ>-plugin-<plugin-id>-<commit12>-01.txt
<YYYY-MM-DDTHHMMSSZ>-provider-<provider>-tool-call-<commit12>-01.txt
<YYYY-MM-DDTHHMMSSZ>-gates-<commit12>-01.txt
```

Allowed extensions: `.json`, `.md`, `.txt`, `.png`, `.svg`. Do not use `.log`:
the repository `.gitignore` ignores `*.log`. If a raw log must be committed,
review it for secrets first and use `git add -f`; prefer a reviewed `.txt`
summary instead.

## Run manifest

Each run directory contains `run.json`:

```json
{
  "task": "V2-46/<audit|plugin|provider|gates|ci|release>",
  "evidence_id": "<run-directory-basename>",
  "status": "BLOCKED",
  "date_utc": "<YYYY-MM-DDTHH:MM:SSZ>",
  "commit": "<40-hex>",
  "commit_short": "<12-hex>",
  "dirty": false,
  "operator": "<name or role>",
  "machine": {
    "os": "<Windows build or other OS>",
    "arch": "<x86_64 or other>",
    "rustc": "<rustc -Vv first line>",
    "cargo": "<cargo -V>"
  },
  "commands": [
    {
      "command": "<exact command>",
      "exit_code": 0,
      "artifact": "<relative path>"
    }
  ],
  "run_ids": {
    "github_actions": null,
    "provider_request": null,
    "release_tag": null
  },
  "artifacts": [
    {
      "path": "<relative path>",
      "sha256": "<64-hex>",
      "redaction_reviewed": false
    }
  ],
  "result": {
    "summary": "<one line>",
    "failures": []
  },
  "notes": "<blockers and missing inputs>"
}
```

Rules:

- `evidence_id` is the run directory basename. It is a local record id, not a
  substitute for a provider request ID or a GitHub Actions run ID.
- `status` is `PASS`, `FAIL`, `BLOCKED`, or `DRAFT`. `DONE` is a document-level
  decision made in the checklist, not a substitute for `PASS`.
- `dirty` must be `false`; attach the `git status --porcelain` output as
  `dirty.txt` even when empty.
- For metadata that does not exist, use `null`, not an invented value.
- `run_ids` stays `null` when the surface does not expose an ID.
- Every artifact listed has a real SHA-256 computed after redaction.
- Placeholders in any field mean the run is not complete.

Compute hashes with:

```powershell
$root = (Resolve-Path "<run-dir>").Path
Get-ChildItem -Recurse -File $root |
    Where-Object { $_.Name -notin @("run.json", "artifact-sha256.txt") } |
    Sort-Object FullName |
    ForEach-Object {
        "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower(),
                       $_.FullName.Substring($root.Length + 1)
    } | Set-Content "$root\artifact-sha256.txt"
```

## Redaction

Never commit or attach:

- API keys, bearer tokens, cookies, passwords, private keys, and Authorization
  headers;
- environment variable values; record only the variable name;
- plugin `user_config` values and manifest `env` values;
- raw provider request or response bodies;
- raw prompts, tool inputs, tool outputs, and unredacted session JSONL;
- unredacted diagnostics exports, terminal scrollback, or screenshots.

Required checks before committing any artifact:

1. Scan the run directory for the exact key or canary value without printing
   it:
   ```powershell
   $secret = $env:ANTHROPIC_API_KEY
   if ($secret) {
       $hits = Get-ChildItem -Recurse -File "<run-dir>" |
           Select-String -SimpleMatch $secret
       if ($hits) { throw "secret found in artifacts" }
   }
   ```
2. Scan for common credential shapes and headers:
   ```powershell
   Get-ChildItem -Recurse -File "<run-dir>" |
       Select-String -Pattern '-----BEGIN', 'Authorization:', 'Bearer ', 'sk-', 'ghp_', 'xoxb-'
   ```
   Record only counts in the evidence; do not paste matched lines.
3. Review `diagnostics-export.json` manually. It redacts credential-shaped
   values and URL userinfo, but it retains local paths and session identifiers
   because they are diagnostic. Redact the operator's home directory and any
   user name before committing.
4. Screenshots: crop or redact title bars, notifications, home paths, shell
   history, and any key or token. Prefer a cropped TUI region.
5. Plugin registry: commit only `plugin-registry-redacted.json` produced by
   the safe projection in
   [../../real-world-verification.md](../../real-world-verification.md). The
   raw `installed.json` contains `user_config` values and absolute manifest
   paths; keep it in the local raw directory, not in the repository.
6. Session logs: keep raw `events.jsonl` in the local raw directory. Commit at
   most a reviewed summary with event counts, codes, and hashes, never prompt
   or tool content.

Use `[REDACTED]` consistently. If a secret is committed, treat it as an
incident: revoke or rotate it, remove it from history, and record the
remediation; deleting it in a later commit is not sufficient.

## Storage

- Committed evidence: `docs/evidence/v2/<track>/<run>/`, text and small
  images only. Keep each run under roughly 10 MiB and the whole tree under
  roughly 50 MiB; if a recording is larger, store it outside the repository and
  reference it by path and SHA-256.
- Local raw evidence: `E:\AOX\target\tmp\v2-46\<run>\raw\` or another directory
  under `E:\AOX\target`. Never use `C:` for caches, recordings, backups, or
  session copies.
- Do not commit provider keys, plugin backups, raw registries, raw session
  JSONL, or full diagnostics exports. Keep them local until the run is closed,
  then delete them according to the owner's retention decision.
- Evidence is append-only. Do not edit a past run to make a later result pass;
  publish a new dated run and link it as the superseding record.
- Record the storage location and retention decision in `run.json.notes` when
  any artifact lives outside the repository.

## Re-run procedure

1. Freeze and record the commit:
   ```powershell
   git rev-parse HEAD
   git status --porcelain
   ```
   Stop if the tree is dirty or the commit is not the designated V2 HEAD.
2. Prepare the environment and keep caches on `E:`:
   ```powershell
   $env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
   $env:TMP = "E:\AOX\target\tmp"
   $env:TEMP = "E:\AOX\target\tmp"
   $env:TMPDIR = "E:\AOX\target\tmp"
   ```
   Run `scripts/clean-caches.ps1` at the phase boundary if `E:` free space is
   below about 20 GB.
3. Create `docs/evidence/v2/<track>/<YYYY-MM-DD>-<commit12>/` and the local raw
   directory.
4. Run the track procedure in
   [../../real-world-verification.md](../../real-world-verification.md):
   audit section 1, plugin section 2, provider section 3, gates/CI section 4.
5. Redact, hash, and write `run.json`. Set `redaction_reviewed = true` only
   after the scans and manual review.
6. Update the dated status table in
   [../../real-world-verification.md](../../real-world-verification.md) and the
   booking table in
   [../../external-audit-kit.md](../../external-audit-kit.md). Never copy a V1
   run ID into a V2 record.
7. Verify no placeholder remains in a record claimed as `DONE`, no secret
   appears in the diff, and every artifact in `run.json` exists with a matching
   SHA-256.
8. Commit the reviewed evidence with the documentation status change. Do not
   commit raw or unreviewed artifacts.

## Required artifacts by track

| Track | Required artifacts | Key fields |
|---|---|---|
| audit | `report.md`, `commands.txt`, `tests.txt`, redacted transcripts or screenshots, `run.json` | auditor name and affiliation, independence statement, commit, audit window, PASS/FAIL/NOT TESTED per scope item, findings with severity and disposition, signature |
| plugin | `provenance.json`, `install.txt`, `grant.txt`, `digest-tamper.txt`, `disable.txt`, `uninstall.txt`, `plugin-registry-redacted.json`, screenshots, `run.json` | plugin id/version, author, upstream URL, commit/tag, license, archive SHA-256, manifest/entrypoint/tree SHA-256, declared and granted surfaces, tamper result, disable/uninstall observations |
| provider | `provider-tool-call.txt`, `provider-approval.txt`, `provider-resume.txt`, `provider-unreachable-retry.txt`, `redaction-check.txt`, `diagnostics-export.redacted.json`, `run.json` | provider, model, endpoint host (no key), key env var name, request ID or `not exposed`, tool name, approval outcome, session id, resume observation, retry count, observed error code, redaction result |
| gates/CI | `commit.txt`, `dirty.txt`, `toolchain.txt`, `gates.txt`, `ci.json`, `release.json` or `release-decision.md`, `run.json` | 40-hex commit, empty dirty output, each command and exit code, real GitHub run ID, tag and assets, release decision |
| release | `release.json`, asset SHA-256 list, SBOM, notices, provenance statement, `run.json` | tag, target commit, asset names and hashes, signature or explicit unsigned statement |

A missing required artifact means the track is `BLOCKED`, not `DONE`.
