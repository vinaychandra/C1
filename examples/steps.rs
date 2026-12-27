//! A two-line calculation for comparing source steps with C1 instructions.

/// Compute `n * (n + 1)` with wrapping arithmetic so overflow does not interrupt stepping.
pub fn run(n: i32) -> i32 {
    let x = n.wrapping_add(1);
    x.wrapping_mul(n)
}
