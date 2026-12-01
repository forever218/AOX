# Binary Size Snapshot

Date: 2026-12-01 (V2); bloat analysis remains from the P8-05 build
Target: `x86_64-pc-windows-msvc`
Release profile: `lto = "thin"`, `codegen-units = 1`, `opt-level = "z"`,
`strip = true`, `panic = "unwind"`

## Shipped binaries

| File | Size | Budget |
|---|---:|---:|
| `aox.exe` | 15,343,104 bytes (14.6 MiB) | 20 MB |
| `aox-acp.exe` | 14,440,960 bytes (13.8 MiB) | 20 MB |
| `aox-sdk.exe` | 14,587,904 bytes (13.9 MiB) | 20 MB |
| `aox-sandbox-win.exe` | 305,152 bytes | 5 MB |

`aox-mcp-fixture.exe`, `aox-mcp-adversary.exe`, and
`aox-sandbox-stdio-fixture.exe` are test-only binaries and are not shipped. The
plugin fixture and helper test binaries are also test-only. The ACP and SDK
binaries embed the same core as `aox`; `scripts/check-size.ps1` keeps 20 MB
ceilings on both and a 5 MB ceiling on the helper. V2 code and dependencies
pushed the binaries above 20 MB under the previous profile; adding
`opt-level = "z"` brought the 2026-12-01 build back under the gate without
changing behavior. The bloat/llvm-lines sections below retain the P8-05
analysis build because those tools are not installed here.

## cargo bloat

Analysis build: release profile with debug information in `target/analysis`
(`CARGO_PROFILE_RELEASE_DEBUG=1`, `CARGO_PROFILE_RELEASE_STRIP=false`).
The stripped product binary is the size gate; the analysis build only explains
where the bytes go.

`.text` section: 8.3 MiB. File size: 11.8 MiB.

### By crate (top 30)

| File | .text | Size | Crate |
|---:|---:|---:|---|
| 14.5% | 20.3% | 1.7 MiB | std |
| 3.9% | 5.5% | 467.8 KiB | rustls |
| 3.0% | 4.2% | 359.3 KiB | (unattributed) |
| 2.8% | 3.9% | 332.5 KiB | h2 |
| 2.6% | 3.7% | 314.6 KiB | regex_automata |
| 2.3% | 3.3% | 278.3 KiB | tokio |
| 2.2% | 3.2% | 270.1 KiB | aox_agent |
| 2.1% | 3.0% | 253.8 KiB | aox_session |
| 2.0% | 2.8% | 240.7 KiB | aox_tui |
| 1.8% | 2.6% | 220.0 KiB | regex_syntax |
| 1.8% | 2.5% | 210.4 KiB | aox_mcp |
| 1.7% | 2.4% | 203.5 KiB | serde_core |
| 1.6% | 2.3% | 194.7 KiB | aws_lc_sys |
| 1.5% | 2.1% | 183.2 KiB | aho_corasick |
| 1.5% | 2.0% | 174.7 KiB | hyper_util |
| 1.5% | 2.0% | 174.4 KiB | aox_api |
| 1.4% | 2.0% | 168.8 KiB | reqwest |
| 1.3% | 1.8% | 156.3 KiB | hyper |
| 1.1% | 1.6% | 135.7 KiB | aox_tools_builtin |
| 1.1% | 1.5% | 130.2 KiB | serde_json |
| 1.0% | 1.5% | 124.5 KiB | aox_memory |
| 0.8% | 1.1% | 98.0 KiB | aox_llm_anthropic |
| 0.8% | 1.1% | 94.5 KiB | aox_session_jsonl |
| 0.7% | 1.0% | 84.7 KiB | toml_edit |
| 0.7% | 1.0% | 84.2 KiB | aox_types |
| 0.7% | 1.0% | 82.1 KiB | http |
| 0.7% | 0.9% | 80.4 KiB | aox_llm_openai |
| 0.7% | 0.9% | 78.6 KiB | aox_tools |
| 0.7% | 0.9% | 78.3 KiB | ignore |
| 0.6% | 0.9% | 74.9 KiB | webpki |

101 smaller crates account for the remaining 9.8% of the file (13.8% of
`.text`).

### By function (top 18)

| File | .text | Size | Crate | Function |
|---:|---:|---:|---|---|
| 1.0% | 1.4% | 122.4 KiB | aox_session | `SessionEventData` serde deserializer (content) |
| 0.9% | 1.2% | 103.7 KiB | aox_tui | `screens::render` |
| 0.9% | 1.2% | 102.9 KiB | aox_session | `SessionEventData` serde deserializer (slice) |
| 0.7% | 1.0% | 89.2 KiB | aox_agent | `run_turn_with_abort_reason` |
| 0.7% | 1.0% | 84.5 KiB | aox_llm_anthropic | `stream` |
| 0.7% | 1.0% | 81.6 KiB | aox_agent | `run_turn_with_abort_reason` (second instantiation) |
| 0.6% | 0.9% | 74.5 KiB | aox_llm_openai | `stream` |
| 0.5% | 0.7% | 56.6 KiB | h2 | HTTP/2 connection poll |
| 0.3% | 0.5% | 38.9 KiB | aox_mcp | `McpClient::connect` |
| 0.3% | 0.4% | 37.0 KiB | toml_edit | value parser |
| 0.3% | 0.4% | 36.6 KiB | std | quicksort for language variants |
| 0.3% | 0.4% | 35.0 KiB | aox_config | `AoxConfig::load` |
| 0.3% | 0.4% | 31.4 KiB | regex_automata | meta strategy |
| 0.3% | 0.4% | 31.1 KiB | hyper_util | client send request |
| 0.2% | 0.3% | 29.3 KiB | hyper_util | client connect |
| 0.2% | 0.3% | 29.1 KiB | aox_mcp | `start_servers` |
| 0.2% | 0.3% | 29.0 KiB | aox_agent | `execute_prepared` |
| 0.2% | 0.3% | 28.4 KiB | aox_tui | event loop |

10,182 smaller functions make up the remaining 7.0 MiB of `.text`.

## cargo llvm-lines

Analysis build: release with debug information and `lto = false` in
`target/analysis` (llvm-lines reads pre-LTO IR).

Total: 5,857 lines, 271 instantiations in the `aox-tui` crate (dependency
crates are not counted by this snapshot).

| Lines | Copies | Function |
|---:|---:|---|
| 958 | 1 | `aox_tui::launch::LaunchArgs::parse` |
| 257 | 1 | `alloc::raw_vec::RawVecInner::grow_amortized` |
| 255 | 7 | `Box<T>::drop` |
| 211 | 1 | `aox::main` |
| 210 | 1 | `alloc::alloc::Global::grow_impl` |
| 188 | 3 | `anyhow::error::object_reallocate_boxed` |
| 154 | 1 | `alloc::raw_vec::RawVecInner::try_allocate_in` |
| 117 | 1 | `alloc::alloc::Global::alloc_impl` |
| 116 | 1 | `Iterator::size_hint` for `Chain` |
| 98 | 1 | `Vec::from_iter` |
| 93 | 1 | `fmt::Write::write_fmt` |
| 93 | 1 | `alloc::raw_vec::finish_grow` |
| 91 | 7 | `LaunchArgs::parse` closure |
| 82 | 1 | `anyhow::__private::format_err` |
| 77 | 1 | `Vec::extend_desugared` |

The snapshot is descriptive, not a gate. The size gate remains the stripped
release binary against 20 MB.

## Notes

- `cargo bloat` attributes symbols heuristically; percentages do not sum to
  100% across sections.
- The HTTP/TLS stack remains the largest external cost; `aox_mcp` adds about
  210 KiB of `.text` for the stdio client and its JSON-RPC types. `aox-adapter`
  and `aox-sdk` add shared framing and the SDK server on top of the core.
- Re-measure after any dependency or provider change and update this snapshot.
