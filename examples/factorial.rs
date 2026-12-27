pub fn run(mut n: u32) -> u32 {
    let mut product = 1u32;
    while n > 1 {
        product = product.wrapping_mul(n);
        n -= 1;
    }
    product
}
