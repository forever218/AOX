# Fuzz Targets

`fuzz/src/lib.rs` holds the shared entry points. The cargo-fuzz targets
exercise them with libFuzzer:

```sh
cargo install cargo-fuzz
cargo +nightly fuzz run jsonl_event -- -max_total_time=60
cargo +nightly fuzz run jsonl_recovery -- -max_total_time=60
cargo +nightly fuzz run policy_rule -- -max_total_time=60
cargo +nightly fuzz run policy_evaluate -- -max_total_time=60
cargo +nightly fuzz run plugin_manifest -- -max_total_time=60
cargo +nightly fuzz run mcp_framing -- -max_total_time=60
cargo +nightly fuzz run lsp_framing -- -max_total_time=60
cargo +nightly fuzz run shell_policy -- -max_total_time=60
cargo +nightly fuzz run markdown_render -- -max_total_time=60
cargo +nightly fuzz run cwd_path -- -max_total_time=60
```

libFuzzer needs a nightly toolchain and a linker-visible sanitizer runtime.
On Windows MSVC without the Visual Studio AddressSanitizer component, linking
fails on `clang_rt.asan_dynamic_runtime_thunk-x86_64.lib`; `-s none` also
fails on unresolved sancov symbols. Use a CI image or developer machine with
LLVM ASan for the libFuzzer path.

## Internal parsers

The MCP line parser, the LSP `Content-Length` framing parser, and JSONL
recovery are crate-private in `aox-mcp`, `aox-lsp`, and `aox-session-jsonl`.
The fuzz crate compiles those exact files through `#[path]` includes so the
targets still drive production parsing. If one of those modules starts
importing `crate::` items beyond what the fuzz crate provides, the change must
either expose a public test hook there or update `fuzz/src/lib.rs`; the fuzz
build is the guard.

Plugin manifests are parsed through the public `aox_plugin::PluginManifest`
Deserialize implementation. Manifest validation and digest binding load files
from disk and are covered by `aox-plugin` tests, not by the fuzz target.
Markdown covers the transcript renderer in `aox_tui::markdown`; full-frame
rendering is covered by the `aox-tui` soak, not by libFuzzer.

## Fixed-budget stable runner

The runner applies deterministic mutations to seed inputs, calls every
entry point, catches panics, and fails the run on any crash. It needs only
stable Rust:

```sh
cargo run --release --manifest-path fuzz/Cargo.toml --bin mutation_runner -- --iterations 100000
```

The runner reports per-target iteration and crash counts; `--iterations`
applies to each target. The fixed seed makes the run reproducible; pass
`--seed <n>` to vary it.

## Lockfile

`fuzz` is a separate workspace. After dependency changes here, refresh its
lockfile before a `--locked` build:

```sh
cargo generate-lockfile --manifest-path fuzz/Cargo.toml
```

Corpus, artifacts, and target directories are ignored. The libFuzzer targets
remain the canonical CI path; the runner is the portable fallback for hosts
without LLVM.
