#![no_std]
#![no_main]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
#[inline(never)]
fn twice(n: u32) -> u32 { n.wrapping_mul(2) }
#[unsafe(no_mangle)]
pub extern "C" fn run(mut n: u32) -> u32 {
    let mut sum: u32 = 0;
    while n != 0 {
        sum = sum.wrapping_add(twice(n));
        n = n.wrapping_sub(1);
    }
    if sum == 0 { 7 } else { sum }
}
