pub fn run(n: i32) -> i32 {
    let x = n.wrapping_add(1);
    x.wrapping_mul(n)
}
