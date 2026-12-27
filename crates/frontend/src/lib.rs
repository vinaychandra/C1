//! Compile local Rust snippets and recover their source locations from Wasm.
//!
//! Start with [`compile`] to turn top-level public functions into Wasm exports
//! inside the macOS compiler sandbox. Pass the returned bytes to [`lines`] to
//! map instruction byte offsets back to the submitted, one-based Rust lines.
//! Compilation never executes the module; translation and execution belong to
//! the caller. Line extraction also works on non-macOS hosts.

mod dwarf;
#[cfg(target_os = "macos")]
mod sandbox;
#[cfg(target_os = "macos")]
mod source;

pub use dwarf::lines;

/// Source basename shared by compilation, diagnostics, and DWARF filtering.
const SNIPPET_FILE: &str = "snippet.rs";
/// Number of injected source lines to subtract from compiler line numbers.
const PRELUDE_LINES: u32 = 1;

/// Compile a Rust snippet to Wasm without running the resulting code.
///
/// Accepts Rust 2024 source, adds `no_std` and a trapping panic handler, and
/// exports concrete top-level `pub fn`s. Both modes emit source line tables;
/// `optimized` selects optimization level 2 instead of 0.
///
/// Requires macOS, `sandbox-exec`, and a rustup toolchain with the
/// `wasm32-unknown-unknown` target. Returns an error on other platforms, compiler
/// failure, resource-limit failure, or output outside the C1 Wasm feature profile.
/// Successful validation does not guarantee that the C1 translator can lower
/// every operation. The sandbox has no hard RAM quota and is intended for local,
/// single-user use, not a public compilation service.
pub fn compile(source: &str, optimized: bool) -> anyhow::Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    return sandbox::compile(source, optimized);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (source, optimized);
        anyhow::bail!("Rust snippet compilation requires the macOS sandbox")
    }
}
