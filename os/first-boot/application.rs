//! Two domains use this code with different inputs and independent private state.

/// Keep a real call in the loop so preemption can interrupt a live return frame.
#[inline(never)]
fn add(total: u32, next: u32) -> u32 {
    total.wrapping_add(next)
}

/// Sum the integers from one to n without yielding or importing any OS services.
pub fn run(mut n: u32) -> u32 {
    let mut total = 0;
    while n != 0 {
        total = add(total, n);
        n -= 1;
    }
    total
}
