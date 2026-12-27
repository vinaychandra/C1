//! Local Rust compiler and Wasm line information.

mod dwarf;
#[cfg(target_os = "macos")]
mod sandbox;
#[cfg(target_os = "macos")]
mod source;

pub use dwarf::lines;

const SNIPPET_FILE: &str = "snippet.rs";
const PRELUDE_LINES: u32 = 1;

/// Compile a Rust snippet to Wasm without running the resulting code.
pub fn compile(source: &str, optimized: bool) -> anyhow::Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    return sandbox::compile(source, optimized);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (source, optimized);
        anyhow::bail!("Rust snippet compilation requires the macOS sandbox")
    }
}
