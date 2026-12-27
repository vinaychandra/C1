//! C starts with clean memory. Change 40 to try a different sum.

/// This instance has its own zero-initialized data, even when it reuses B's page.
static mut TOTAL: u32 = 0;

/// Keep a real call in the loop so the timer can interrupt a live frame.
#[inline(never)]
fn add(total: u32, next: u32) -> u32 {
    total.wrapping_add(next)
}

/// Sum the integers from 1 through 40, starting from the new instance's static.
pub fn run() -> u32 {
    // SAFETY: this single-threaded instance owns the aligned static.
    let mut total = unsafe { core::ptr::read_volatile(&raw const TOTAL) };
    let mut next = 40;
    while next != 0 {
        total = add(total, next);
        next -= 1;
    }
    total
}
