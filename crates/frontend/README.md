# Rust snippet frontend

Turn a Rust snippet into Wasm exports, then recover the source lines used by the
lab's debugger. Compilation never executes the resulting module.

## Compile and locate

1. Call `compile(source, optimized)` with Rust 2024 source. The frontend adds
   `no_std` and a trapping panic handler. Write concrete, top-level `pub fn`s for
   lab exports; private helpers work, but nested, generic, and macro-generated
   functions are not supported as automatic exports.
2. Choose debug (`opt-level=0`) to retain loops and calls, or optimized
   (`opt-level=2`). Both emit line tables and default to MVP code generation.
   Output is validated against the C1 Wasm feature profile; the translator still
   decides which modules, imports, and operations it can lower.
3. Pass the bytes to `lines(wasm)`. Look up the last row at or before an
   instruction's **absolute Wasm byte offset**. Positive values are one-based
   submitted-source lines; zero means unmapped or the end of a mapped range.

Line extraction rebases LLVM/LLD's code-payload-relative DWARF addresses and
removes the one-line prelude. Library and injected runtime locations are not user
source, but an inlined library operation can inherit its snippet call-site line.
Optimizations may merge, move, or eliminate locations. Modules without snippet
DWARF yield an empty map; malformed input reports an error. Extraction is available
on non-macOS hosts even though compilation is not.

## Local containment and limits

Compilation requires macOS with `/usr/bin/sandbox-exec`, a trusted `rustup` on
`PATH`, and `rustup target add wasm32-unknown-unknown` for the active toolchain.
It fails closed elsewhere. The installed sysroot is trusted and visible to the
compiler, so do not store private files there.

- Runs installed `rustc` and `rust-lld` directly, without a shell, Cargo, or build
  scripts.
- Allows reads in the sysroot and per-request temporary directory. The literal
  `/` directory read required for startup grants no descendants.
- Allows writes only in the temporary directory and has no network allow rule.
- Clears the inherited environment, supplying only a relative `TMPDIR` and the C
  locale. Returns only snippet-prefixed source diagnostics from stderr.

| Resource | Limit |
| --- | --- |
| Submitted source | 64 KiB |
| Compiler/linker group elapsed time | 8 seconds |
| CPU time per subprocess | 5 seconds |
| Each output file | 8 MiB |
| Raw stderr prefix read for diagnostics | 16 KiB |

Core dumps are disabled; a wall timeout kills the process group. There is **no
hard RAM quota**: address-space and data-segment rlimits were rejected on the
development macOS host. This is a local single-user compiler, not a public
compilation service.

## Read and verify

The implementation is split by boundary: `src/source.rs` wraps source without
disturbing its lines, `src/sandbox.rs` contains the compiler process, and
`src/dwarf.rs` recovers debugger locations. `src/lib.rs` exposes `compile` and
`lines`.

On macOS, run `cargo test -p c1-frontend --locked`. The tests use real compilation
to check both DWARF modes, exports, profile rejection, diagnostics, source limits,
environment isolation, and sandbox denial of external `include` fixtures.
Generate the implementation tour with
`cargo doc -p c1-frontend --no-deps --document-private-items --open`.
