//! Standalone `no_std` rustc fixture with a loop, an out-of-line call, and a zero-input fallback.
#![no_std]
#![no_main]
/// Supply the panic path without linking a runtime.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
/// Double with wrapping arithmetic and retain a call site in both optimization profiles.
#[inline(never)]
fn twice(n: u32) -> u32 { n.wrapping_mul(2) }
/// Sum twice each descending counter value, substituting seven when the wrapped sum is zero.
#[unsafe(no_mangle)]
pub extern "C" fn run(mut n: u32) -> u32 {
    let mut sum: u32 = 0;
    while n != 0 {
        sum = sum.wrapping_add(twice(n));
        n = n.wrapping_sub(1);
    }
    if sum == 0 { 7 } else { sum }
}
