# Rust snippet frontend

`compile(source, optimized)` accepts a Rust 2024 `no_std` snippet. Write concrete, top-level `pub fn`s for lab exports. Ordinary private helpers work, but nested, generic, and macro-generated functions are not automatically exported. Debug uses `opt-level=0` to preserve loops and calls; optimized uses `opt-level=2`. Both emit line tables and default to MVP code generation. The frontend validates the resulting Wasm against the C1 feature profile; the translator still decides which modules, imports, and operations it can lower.

`lines(wasm)` translates LLVM/LLD's code-payload-relative DWARF addresses to absolute Wasm byte offsets and removes the one-line `no_std` prelude. For any operator, use the last row at or before its offset. Line 0 means unmapped, including the end of a sequence. Rust library or injected panic-handler locations are not pasted source; for inlined library operations, a DWARF call site in the snippet supplies the line instead. Optimizations can merge, move, or eliminate source locations.

## Local containment and limits

- Requires macOS with `/usr/bin/sandbox-exec`, a trusted `rustup` on `PATH`, and `rustup target add wasm32-unknown-unknown` for the active toolchain. It fails closed elsewhere. The toolchain itself is trusted and its installed sysroot is visible to the compiler; do not store private files there.
- Runs the installed `rustc` and its `rust-lld` directly, not via a shell, Cargo, or a build script. The default-deny profile reads only the installed sysroot and per-request temporary directory, with a literal `/` directory read needed at macOS startup (no descendants). The sandbox has no network allow rule. Writes are limited to the temporary directory. The child inherits no environment variables; it receives only a relative `TMPDIR` and the C locale.
- Caps: 64 KiB source, 8 seconds elapsed for the sandboxed compiler/linker group, 5 CPU seconds per subprocess, 8 MiB per output file, and 16 KiB of raw stderr read back for brief source diagnostics. Core dumps are disabled. A wall timeout kills the process group. This macOS host rejects hard address-space and data-segment rlimits; there is **no hard RAM quota**. Keep this a local single-user compiler, not a public compilation service.

Verify on macOS with `cargo test -p c1-frontend --locked`. The integration tests exercise real Rust compilation, both DWARF modes, Wasm profile rejection, diagnostics, an oversized snippet, environment isolation, and the kernel sandbox's denial of a harmless external fixture via the `include` macros.
