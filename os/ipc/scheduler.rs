//! The OS rotates two runnable contexts. It has no mailbox binding or grant imports.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// Run the designated worker until yield, preemption or termination.
    fn context_switch(target: u64) -> u32;
    /// Discard a terminated worker's retained stacks.
    fn context_release(target: u64) -> u32;
    /// Withdraw the setup mappings only after both workers are gone.
    fn domain_retire(domain: u64) -> u32;
    /// Enable source zero on the controller.
    fn device_write32(bank: u64, offset: u64, value: u32) -> u32;
    /// Set an absolute deadline or disarm the timer.
    fn device_write64(bank: u64, offset: u64, value: u64) -> u32;
}

/// Stop on a management refusal rather than inventing a runnable target.
fn check(status: u32) {
    if status != 0 {
        core::arch::wasm32::unreachable();
    }
}

/// A switch back is not a reply. Give both peers CPU time until each has exited.
pub fn run(mut a: u64, mut b: u64, client: u64, service: u64, enable: u64, timer: u64) {
    // SAFETY: the OS has only board-scoped scheduling, lifecycle and device access.
    unsafe {
        check(device_write32(enable, 0x10008, 1));
        let mut deadline = 0_u64;
        while a != 0 || b != 0 {
            if a != 0 {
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
        check(domain_retire(service));
        check(domain_retire(client));
    }
}
