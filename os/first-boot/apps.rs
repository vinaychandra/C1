//! Run two or three independently compiled apps. The scheduler gets handles, not mail.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// Hand the CPU to a worker in the boot roster.
    fn context_switch(worker: u64) -> u32;
    /// End a domain's grants and prevent further execution.
    fn domain_retire(domain: u64) -> u32;
    /// Release the worker's private execution storage.
    fn context_release(worker: u64) -> u32;
    /// Enable the timer interrupt source.
    fn device_write32(bank: u64, offset: u64, value: u32) -> u32;
    /// Arm or disarm the timer.
    fn device_write64(bank: u64, offset: u64, value: u64) -> u32;
}

/// A refused request is a setup error, not a reason to try another handle.
fn check(status: u32) {
    if status != 0 {
        core::arch::wasm32::unreachable();
    }
}

/// A successful dispatch returns after an interrupt, yield, fault or normal exit.
/// The next SWITCH distinguishes a terminated worker without disclosing why.
fn turn(worker: u64, timer: u64, deadline: &mut u64) -> bool {
    *deadline = deadline.wrapping_add(256);
    // SAFETY: the platform checks current authority at each use.
    unsafe {
        check(device_write64(timer, 8, *deadline));
        let status = context_switch(worker);
        check(device_write64(timer, 8, u64::MAX));
        if status == 2 {
            return false;
        }
        check(status);
    }
    true
}

/// Keep shared storage alive until every participant has stopped or timed out.
fn close(domain: u64, worker: u64) {
    // SAFETY: the boot roster binds the domain to this exact context lifetime.
    unsafe {
        check(domain_retire(domain));
        check(context_release(worker));
    }
}

/// Cap the run at 104 rounds so a non-cooperating guest cannot monopolize the lab.
pub fn run(a: u64, b: u64, c: u64, da: u64, db: u64, dc: u64, enable: u64, timer: u64) {
    // SAFETY: enable identifies the controller SET register, not a memory pointer.
    unsafe { check(device_write32(enable, 0x10008, 1)) };
    let mut deadline = 0;
    let (mut first, mut second, mut third) = (true, true, c != 0);
    for _ in 0..104 {
        first = first && turn(a, timer, &mut deadline);
        second = second && turn(b, timer, &mut deadline);
        third = third && turn(c, timer, &mut deadline);
        if !(first || second || third) {
            break;
        }
    }
    if c != 0 {
        close(dc, c);
    }
    close(db, b);
    close(da, a);
}
