# Release Engineering

Date: 2026-12-01. Status: the `v0.1.0` record below is historical. The `0.1.1`
patch is recorded as prepared but not published. Release engineering for the
proposed V2 `0.2.0` release is implemented in this tree; no `0.2.0` tag,
artifact, or publication is recorded, and this change does not create one.
Nothing in this document is evidence that a `0.2.0` release happened, and the
V2 workflow and scripts have not been exercised against a `0.2.0` tag.

## Version plan

| Version | State | Source commit |
|---|---|---|
| `0.1.0` | Published | `2eae1e2` |
| `0.1.1` | Prepared; publication pending | `98564d8` |
| `0.2.0` | Proposed V2 minor; not tagged | the commit that completes V2-48 |

Unless the release commit has already bumped it, `Cargo.toml` declares
workspace version `0.1.1`. The release commit must set
`[workspace.package].version = "0.2.0"` and refresh `Cargo.lock`; those edits
are intentionally left to the release commit so this change does not mix a
version bump with release-engineering work.

`0.2.0` is the recommended SemVer version for the V2 line:

- not `0.1.2`, because V2 adds features and changes the default permission mode
  and working-directory behavior;
- not `1.0.0`, because V2-42 to V2-47 (quality bar, performance budgets,
  cross-platform lanes, documentation claims, external evidence, and the V2
  acceptance matrix) remain TODO;
- a `0.x` minor may change behavior under Semantic Versioning 2.0.0. ACP v1,
  the SDK method set, plugin API v1, manifest v1, and readable older session
  logs are retained.

The compatibility rules are in
[release-compatibility.md](release-compatibility.md).

## 1. Publish 0.1.1 first if it is still pending

Confirm the current state before tagging anything:

```powershell
gh release view v0.1.1
git tag --list v0.1.1
git rev-parse v0.1.1^{commit}
```

If `v0.1.1` has no GitHub release:

1. If the local annotated tag points at `98564d8`, push that tag and let the
   workflow at that commit publish it. If the tag is missing, create it at
   `98564d8` with `git tag -a v0.1.1 98564d8 -m "AOX 0.1.1"`, then push it.
   That workflow predates the V2 gates, boot smoke, and provenance steps, so
   verify its assets with the procedure in section 7 using the `0.1.1` names
   and treat the result as manual evidence.
2. Never move or recreate `v0.1.1` on a V2 commit. A V2 commit contains the
   whole 0.2.0 line and would mislabel the artifact.
3. If the patch must be rebuilt with the current release job, cut a maintenance
   branch from `98564d8` and cherry-pick only release-engineering files. Do not
   merge V2 code into that branch. Replace the `TBD` date in the `0.1.1`
   changelog entry with the publication date before tagging.
4. If the repository owner chooses to roll the three 0.1.1 fixes into `0.2.0`,
   record that decision in the release notes and leave `v0.1.1` unpublished.

If `v0.1.1` is already published, skip this section. Never move a published
tag.

## 2. Prepare the 0.2.0 release commit

1. Set the workspace version to `0.2.0` in `Cargo.toml`, then run
   `cargo check --workspace` once without `--locked` to refresh `Cargo.lock`.
2. Replace `TBD (proposed)` in the `## [0.2.0]` heading of
   [CHANGELOG.md](../CHANGELOG.md) with the release date, for example
   `## [0.2.0] - 2026-12-15`, and empty the `Unreleased` section.
3. Re-read [release-compatibility.md](release-compatibility.md) and update any
   surface version whose code changed.
4. Confirm the V2-48 dependencies are satisfied or explicitly waived by the
   owner: V2-42 (quality bar), V2-43 (performance budgets), V2-44
   (cross-platform lanes), V2-46 (external evidence), and V2-47 (V2 acceptance
   matrix). The task list makes V2-48 depend on them. Do not silently publish
   while they are TODO.
5. Commit on `main` with a clean working tree and wait for all CI jobs,
   including the Windows gates, quality, and package jobs, to pass at that
   commit.

## 3. Run the local gates

Use the project environment rules: keep `CARGO_HOME` and temporary files under
`E:\AOX\target\tmp` so no cache moves to `C:`.

```powershell
$env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
$env:RUSTDOCFLAGS = "-D warnings"; cargo doc --workspace --no-deps
cargo deny check
```

Then build and stage a local package:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package.ps1
```

`package.ps1` builds only the four shipped binaries, verifies their version
output, checks the exact executable set in the staging directory, runs an SBOM,
and boots the release TUI that was just staged in a real Windows console before
writing the ZIP.
`-SkipBootSmoke` exists only for a non-interactive local debugging session; it
must not be used for a release. `-SkipBuild` reuses existing release binaries
and still runs the checks.

To produce the combined Windows desktop + CLI installer, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-installer.ps1
```

`package-installer.ps1` stages the four product binaries plus
`aox-gui-tauri.exe`, verifies the exact executable set, and compiles
`scripts/aox-setup.iss` with Inno Setup 7 (`ISCC.exe`), then silently installs,
verifies, and uninstalls the result. The installer and desktop ZIP land in
`dist/`. Tauri's own bundler is disabled in `tauri.conf.json`
(`bundle.active = false`); build the GUI with `--no-bundle` and let Inno own
the installer so that the CLI, ACP, SDK, and sandbox helper are always included.

## 4. Tag checks

Create an annotated tag only after the release commit is pushed and CI is
green at that commit:

```powershell
git tag -a v0.2.0 -m "AOX 0.2.0"
git push origin v0.2.0
```

The repository owner performs the push. Before pushing, confirm:

- `git status --porcelain` is empty and `HEAD` is on `main`;
- the tag name is exactly `v` plus the `Cargo.toml` workspace version;
- `CHANGELOG.md` has a `## [0.2.0]` entry with a real date, not `TBD` or
  `proposed`;
- the tag is annotated (`git cat-file -t v0.2.0` prints `tag`);
- the tag is new and has never been published;
- `cargo test --workspace --locked` passes on the tagged commit;
- the Windows CI jobs (gates, quality, package) passed on the tagged commit;
- the previous `v0.1.1` decision from section 1 is recorded.

The tag workflow repeats the mechanical checks: tag versus workspace version,
annotated tag object, tag commit contained in `origin/main`, a non-`TBD`
changelog entry, the full gates, and the package checks.

## 5. What the tag workflow does

`.github/workflows/release.yml` runs on a `v*` tag push:

1. `gates` on `ubuntu-latest`: `cargo fmt --all --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace --locked`, rustdoc with `-D warnings`, and
   `cargo deny check`.
2. `windows-gates` on `windows-latest`: the same format, clippy, test, and
   rustdoc gates on the shipped platform, with `AOX_SANDBOX_WIN` pointing at
   the freshly built helper.
3. `windows-release` on `windows-latest`: checks out full history, verifies the
   tag, changelog, version, and `main` ancestry, then runs
   `scripts/package.ps1` with `AOX_BUILD_COMMIT` set to the tag commit.
4. Verifies the ZIP checksum, unpacks it, checks the exact shipped binaries and
   metadata files, checks `aox`, `aox-acp`, and `aox-sdk` version output, and
   requires `BUILD-INFO.txt` to name the tag commit and unsigned signing status.
5. Composes release notes from the matching changelog section plus
   verification, signing, and reproducibility statements.
6. Writes an unsigned SLSA-style in-toto statement for the ZIP and a
   `SHA256SUMS` manifest covering every release asset, then verifies every
   digest in the manifest.
7. Creates a GitHub build-provenance attestation for the ZIP through the
   workflow's OIDC identity.
8. Refuses to overwrite an existing GitHub release, then creates the release
   with the ZIP, `.sha256` file, SBOM, notices, provenance statement,
   `SHA256SUMS`, and release notes.

`ci.yml` still runs the broader CI matrix on every push and pull request,
including coverage, fuzz, the third-party MCP job, and all Windows jobs.

## 6. Artifact

A release is a Windows ZIP produced by `scripts/package.ps1`, with an optional
combined desktop installer produced by `scripts/package-installer.ps1`:

- `aox.exe`, `aox-acp.exe`, `aox-sdk.exe`, and `aox-sandbox-win.exe`;
- `BUILD-INFO.txt` with version, target, commit, build time, helper/ACP/SDK
  names, and `signing: unsigned (no Authenticode certificate)`;
- `aox-sbom.cdx.json` (CycloneDX 1.5) and `THIRD-PARTY-NOTICES.txt`;
- `README.md`, `CHANGELOG.md`, `LICENSE`, `AGENTS.md`, `SECURITY.md`,
  `config.example.toml`, and `docs/`.

The desktop installer adds `aox-gui-tauri.exe` and ships the same files under
`dist/aox-<version>-<host>-setup.exe`; its desktop ZIP is
`dist/aox-<version>-<host>-desktop.zip`.

The script builds with `--locked` and reads the commit from
`AOX_BUILD_COMMIT` or `git rev-parse --short=12 HEAD`; it passes the value
through `build.rs` and rejects a package whose `aox --version` does not name
that commit. `aox --version` prints:

```text
aox <version> x86_64-pc-windows-msvc release commit=<sha>
```

For the proposed release that is `aox 0.2.0 ...`. The `v0.1.0` and pending
`v0.1.1` artifacts print their own version.

`dist/<name>.zip.sha256` contains the digest in standard `sha256sum` format.
A local package writes `dist/SHA256SUMS` for the ZIP, SBOM, and notices; the
release workflow rewrites it to cover the ZIP, SBOM, notices, provenance
statement, and release notes. SBOM and notices are also copied beside the ZIP
for release assets.

## 7. Verify a published artifact

Run this only after a release exists. Replace `0.2.0` if a different version
was published.

```powershell
$name = "aox-0.2.0-x86_64-pc-windows-msvc"
$zip = "$name.zip"
Get-FileHash -Algorithm SHA256 -LiteralPath $zip
Get-Content "$zip.sha256"
Get-Content SHA256SUMS
gh attestation verify $zip -R forever218/AOX
```

Check every digest in `SHA256SUMS`:

```powershell
Get-Content SHA256SUMS | ForEach-Object {
    $hash, $file = $_ -split '  ', 2
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash.ToLowerInvariant()
    if ($actual -ne $hash) { throw "checksum mismatch: $file" }
}
```

Unpack and check the binaries:

```powershell
Expand-Archive -LiteralPath $zip -DestinationPath smoke
$root = Get-ChildItem smoke -Directory | Select-Object -First 1
& (Join-Path $root.FullName "aox.exe") --version
& (Join-Path $root.FullName "aox-acp.exe") --version
& (Join-Path $root.FullName "aox-sdk.exe") --version
foreach ($file in @("aox-sandbox-win.exe", "aox-sbom.cdx.json", "THIRD-PARTY-NOTICES.txt", "BUILD-INFO.txt")) {
    if (-not (Test-Path (Join-Path $root.FullName $file))) { throw "missing $file" }
}
```

`aox --version` must name the tag commit. Keep `aox-sandbox-win.exe`
next to `aox.exe`; Windows shell execution fails closed without it.
`aox-acp.exe` and `aox-sdk.exe` are separate automation servers, not
subcommands. Inspect the SBOM and provenance as JSON:

```powershell
Get-Content "$name.sbom.cdx.json" | ConvertFrom-Json | Select-Object bomFormat, specVersion
Get-Content "$name.provenance.intoto.json" | ConvertFrom-Json
```

The packaged TUI boot smoke is part of packaging. To repeat it manually, run
`scripts/terminal-smoke.ps1` on the release build; it starts `aox.exe` in a
real console, requires a session to be created, and checks idle RSS.

## 8. Signing, provenance, and reproducibility

Windows Authenticode signing is not configured. The ZIP and all executables
are therefore unsigned. This is stated in `BUILD-INFO.txt` and in the release
notes; do not describe an artifact as signed.

Two other records exist:

- The GitHub build-provenance attestation is signed by the workflow's OIDC
  identity and binds the ZIP digest to the repository, workflow, commit, and
  run. Verify it with `gh attestation verify`.
- The attached `<name>.provenance.intoto.json` is an unsigned SLSA-style
  in-toto statement. It records the subject SHA-256, tag, version, target,
  commit, workflow run, and build command. Its value is the digest binding and
  the human-readable build record, not cryptographic authenticity. Do not claim
  a SLSA level for it.

Reproducibility statement: the ZIP is not promised to be bit-for-bit
reproducible. `Compress-Archive` timestamps and the `BUILD-INFO.txt` build time
vary. To compare a rebuild, check out the same commit, build with the same Rust
toolchain (`1.90.0`) for `x86_64-pc-windows-msvc`, use the same
`AOX_BUILD_COMMIT` value as the release run, and compare per-binary SHA-256
hashes, not the ZIP. The workflow sets `AOX_BUILD_COMMIT` to the full commit
SHA; a local default is the 12-character short SHA. The SBOM is deterministic
for a fixed `Cargo.lock` and `cargo metadata` result because it contains no
timestamp; the provenance statement is deterministic except for its digest
inputs.

## 9. Rollback

Before publication:

- Cancel the workflow run.
- If the tag was pushed but no release exists, delete the remote and local tag,
  fix the commit, and create a new annotated tag. Do not reuse a tag that has
  been visible long enough to be consumed.

  ```powershell
  git push origin --delete v0.2.0
  git tag -d v0.2.0
  ```

- Delete any local `dist` artifacts from the failed attempt before rebuilding.

After publication:

- Do not move or force-push a published tag. A GitHub attestation is bound to
  the artifact digest, so replacing assets under the same tag is not a valid
  rollback.
- To withdraw a release, run `gh release edit v0.2.0 --draft` to unpublish it,
  or `gh release delete v0.2.0 --yes` if the release must be removed. Remove or
  replace individual bad assets only when the replacement is rebuilt from the
  same commit and the release notes record the change.
- Publish a new patch version (`0.2.1`) for any fix. Announce the reason and
  keep the withdrawn assets available for audit where policy allows.

User rollback:

- Keep the previous ZIP, setup executable, and their `SHA256SUMS`; a rollback
  is reinstalling the previous setup or replacing the unpacked directory.
- A 0.2.0 write open migrates a session header to v4. An older binary then
  refuses that session as a future format. Back up session directories before
  opening them with 0.2.0 if a downgrade may be needed; restoring the session
  directory from a backup is the supported path.
- Plugin installs can be rolled back within 0.2.0 with the recorded previous
  version; this does not downgrade the AOX binary or the session format.

## Historical v0.1.0 release

`v0.1.0` was published from commit `2eae1e2` by
[run 46163626890](https://github.com/forever218/AOX/actions/runs/46163626890):
<https://github.com/forever218/AOX/releases/tag/v0.1.0>. Assets:

| Asset | Size | SHA-256 |
|---|---|---|
| `aox-0.1.0-x86_64-pc-windows-msvc.zip` | 19,814,505 B | `cedebea05aa4bb466e0a12109dc9a8d130d3cfd4094f4384b9c1d1ba309ed74f` |
| `...zip.sha256` | 104 B | `61dc9324...` |
| `...sbom.cdx.json` | 149,441 B | `1b4a0298...` |
| `...THIRD-PARTY-NOTICES.txt` | 30,645 B | `69d5dbb8...` |

The run's `Attest release provenance` step succeeded, so the ZIP has a GitHub
build-provenance attestation in addition to the checksum. That run predates the
V2 gates, boot smoke, `SHA256SUMS`, and in-toto statement described above.

## Open blockers for a 0.2.0 publication

- V2-42 to V2-47 remain TODO; the task list makes V2-48 depend on them.
- `0.1.1` publication is still pending as recorded above and must be resolved
  first or explicitly folded into `0.2.0`.
- No independent external security audit and no external-author plugin package
  exist yet ([real-world-verification.md](real-world-verification.md)).
- Windows Authenticode signing is not configured; artifacts are unsigned.
- The tag workflow packages only Windows. Unix builds are available through
  `scripts/package-unix.sh`; they are not attached to the Windows release.
