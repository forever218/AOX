# Fuzz Targets

`fuzz/src/lib.rs` holds the shared entry points. The cargo-fuzz targets
exercise them with libFuzzer:

```sh
cargo install cargo-fuzz
cargo +nightly fuzz run jsonl_event -- -max_total_time=60
cargo +nightly fuzz run policy_rule -- -max_total_time=60
```

libFuzzer needs a nightly toolchain and a linker-visible sanitizer runtime.
On Windows MSVC without the Visual Studio AddressSanitizer component, linking
fails on `clang_rt.asan_dynamic_runtime_thunk-x86_64.lib`; `-s none` also
fails on unresolved sancov symbols. Use a CI image or developer machine with
LLVM ASan for the libFuzzer path.

## Fixed-budget stable runner

The runner applies deterministic mutations to seed inputs, calls the same
`parse_event` and `parse_rule` entry points, catches panics, and fails the
run on any crash. It needs only stable Rust:

```sh
cargo run --release --manifest-path fuzz/Cargo.toml --bin mutation_runner -- --iterations 100000
```

Result on 2026-11-26 (Windows x86_64): 100,000 iterations per target,
0 crashes, 94 ms total. The fixed seed makes the run reproducible; pass
`--seed <n>` to vary it.

Corpus, artifacts, and target directories are ignored. The libFuzzer targets
remain the canonical CI path; the runner is the portable fallback for hosts
without LLVM.
