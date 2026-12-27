//! First Boot's two-slot run queue. No addresses or application data cross this interface.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// A successful switch returns here on the next scheduler activation.
    fn context_switch(target: u64) -> u32;
    /// Discard a terminated context's retained CPU and stack allocation.
    fn context_release(target: u64) -> u32;
    /// Enable the timer source through its controller SET register.
    fn device_write32(bank: u64, offset: u64, value: u32) -> u32;
    /// Program an absolute deadline or disarm the level timer.
    fn device_write64(bank: u64, offset: u64, value: u64) -> u32;
}

/// Stop rather than silently continuing with a broken boot contract.
fn check(status: u32) {
    if status != 0 {
        core::arch::wasm32::unreachable();
    }
}

/// Alternate between live contexts. A root return is discovered on its next SWITCH.
pub fn run(mut a: u64, mut b: u64, enable: u64, timer: u64) {
    // SAFETY: these imports accept scalar arguments and check authority at issue.
    unsafe {
        check(device_write32(enable, 0x10008, 1));
        let mut deadline = 0_u64;
        while a != 0 || b != 0 {
            if a != 0 {
                // The board starts at tick zero. Slots include OS work, not just app time.
                deadline = deadline.wrapping_add(128);
                check(device_write64(timer, 8, deadline));
                let status = context_switch(a);
                check(device_write64(timer, 8, u64::MAX));
                if status == 2 {
                    check(context_release(a));
                    a = 0;
                } else {
                    check(status);
                }
            }
            core::mem::swap(&mut a, &mut b);
        }
    }
}
