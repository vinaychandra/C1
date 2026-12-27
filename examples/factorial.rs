//! A loop for watching the accumulator change at a breakpoint.

/// Multiply down to one, keeping the low 32 bits of the factorial.
pub fn run(mut n: u32) -> u32 {
    let mut product = 1u32;
    while n > 1 {
        product = product.wrapping_mul(n);
        n -= 1;
    }
    product
}
