#!/usr/bin/env bash
# Builds the Unix release package: aox, aox-acp, aox-sdk, docs, and SHA-256.
# No sandbox helper is included: the Unix sandbox fails closed until an OS
# backend exists (see docs/cross-platform.md).
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
skip_build=0

usage() {
    echo "usage: scripts/package-unix.sh [--skip-build]" >&2
}

for arg in "$@"; do
    case "$arg" in
        --skip-build) skip_build=1 ;;
        -h|--help) usage; exit 0 ;;
        *) usage; exit 2 ;;
    esac
done

manifest="$root/Cargo.toml"
version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$manifest" | head -n 1)
if [ -z "$version" ]; then
    echo "could not read the workspace version from $manifest" >&2
    exit 1
fi

host=$(rustc -vV | sed -n 's/^host: //p' | head -n 1)
if [ -z "$host" ]; then
    echo "could not determine the rustc host triple" >&2
    exit 1
fi

commit=${AOX_BUILD_COMMIT:-}
if [ -z "$commit" ]; then
    commit=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null || true)
fi
if [ -z "$commit" ]; then
    commit=unknown
fi
export AOX_BUILD_COMMIT="$commit"
export AOX_BUILD_TARGET="$host"

if [ "$skip_build" -eq 0 ]; then
    (cd "$root" && cargo build --release --locked -p aox-tui -p aox-acp -p aox-sdk)
fi

binary="$root/target/release/aox"
acp="$root/target/release/aox-acp"
sdk="$root/target/release/aox-sdk"
for path in "$binary" "$acp" "$sdk"; do
    if [ ! -f "$path" ]; then
        echo "missing release binary: $path" >&2
        exit 1
    fi
done

package_name="aox-$version-$host"
package_root="$root/target/package"
stage="$package_root/$package_name"
dist="$root/dist"
mkdir -p "$package_root" "$dist"
rm -rf "$stage"
mkdir -p "$stage"

cp "$binary" "$stage/aox"
cp "$acp" "$stage/aox-acp"
cp "$sdk" "$stage/aox-sdk"
cp "$root/README.md" "$stage/README.md"
cp "$root/LICENSE" "$stage/LICENSE"
cp "$root/AGENTS.md" "$stage/AGENTS.md"
cp "$root/SECURITY.md" "$stage/SECURITY.md"
cp "$root/examples/config.toml" "$stage/config.example.toml"
cp -R "$root/docs" "$stage/docs"

built=$(date -u +%Y-%m-%dT%H:%M:%SZ)
{
    echo "aox $version"
    echo "host: $host"
    echo "commit: $commit"
    echo "built: $built"
    echo "helper: none (Unix sandbox fails closed)"
    echo "acp: aox-acp"
    echo "sdk: aox-sdk"
} > "$stage/BUILD-INFO.txt"

version_output=$("$stage/aox" --version)
if [ "$commit" != unknown ] && ! printf '%s' "$version_output" | grep -q "$commit"; then
    echo "packaged aox --version does not name commit $commit: $version_output" >&2
    exit 1
fi
"$stage/aox-acp" --version >/dev/null
"$stage/aox-sdk" --version >/dev/null

archive="$dist/$package_name.tar.gz"
rm -f "$archive" "$archive.sha256"
tar -C "$package_root" -czf "$archive" "$package_name"

if command -v sha256sum >/dev/null 2>&1; then
    hash=$(sha256sum "$archive" | awk '{print $1}')
else
    hash=$(shasum -a 256 "$archive" | awk '{print $1}')
fi
printf '%s  %s\n' "$hash" "$(basename "$archive")" > "$archive.sha256"

echo "Package: $archive"
echo "SHA256:  $hash"
