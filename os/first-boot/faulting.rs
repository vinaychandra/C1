//! A worker leaves a visible marker in private memory, then traps.

/// Use a real write so the reuse test cannot pass on a page that was always clean.
static mut MARKER: u32 = 0;

/// With no local handler this fault retires B alone. It does not fault the scheduler.
pub fn run() -> u32 {
    // SAFETY: this single-threaded instance owns the aligned static.
    unsafe { core::ptr::write_volatile(&raw mut MARKER, 0xa5a5_a5a5) };
    core::arch::wasm32::unreachable()
}
