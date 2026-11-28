# Release Engineering

Date: 2026-11-28. Status: local packaging and tag workflow implemented; the
GitHub workflow has not been executed in this environment.

## Artifact

A release is a Windows ZIP produced by `scripts/package.ps1`:

- `aox.exe`, `aox-acp.exe`, `aox-sdk.exe`, and `aox-sandbox-win.exe`;
- `BUILD-INFO.txt` with version, target, commit, and build time;
- `aox-sbom.cdx.json` (CycloneDX 1.5) and `THIRD-PARTY-NOTICES.txt`;
- docs, license, security policy, and example config.

The script builds with `--locked` and only the four shipped binaries. It reads
the commit from `AOX_BUILD_COMMIT` or `git rev-parse --short=12 HEAD`, passes it
through `build.rs`, and rejects a package whose `aox --version` does not name
that commit when the commit is known. `aox --version` prints:

```text
aox 0.1.0 x86_64-pc-windows-msvc release commit=<sha>
```

`dist/<name>.zip.sha256` contains the SHA-256 digest in standard `sha256sum`
format. SBOM and notices are also copied beside the ZIP for release assets.

## CI

`.github/workflows/release.yml` runs on `v*` tags on `windows-latest`:

1. checkout with full history (`fetch-depth: 0`);
2. package with locked dependencies and the tag's commit;
3. unpack the ZIP and verify `aox --version` names that commit, and that the
   SBOM/notices/BUILD-INFO files exist;
4. create a GitHub build-provenance attestation for the ZIP;
5. create the GitHub release with the ZIP, checksum, SBOM, and notices.

`ci.yml` continues to run format, clippy, tests, docs, cargo-deny, the Windows
helper test matrix, and the package smoke.

## Reproducibility and limits

The artifact is traceable to a commit and target through `BUILD-INFO.txt`,
`--version`, the attestation, and SHA-256. It is not promised to be
bit-for-bit reproducible: `Compress-Archive` timestamps and `BUILD-INFO.txt`
build time vary, and Rust embeds target-specific paths. For a reproducible
comparison, rebuild the same commit with the same Rust toolchain and compare
the binary hashes, not the ZIP.

Windows Authenticode signing is not configured. Add a certificate step before
`Publish release` if the distribution channel requires it; the existing
checksum and GitHub provenance remain valid. No macOS/Linux artifact is
produced by the Windows-only v1 release job.
