//! A small round-robin OS. Domain management never requires reading an app's stack.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// Request publication of an admitted root. Zero means refusal.
    fn domain_create(launch: u64) -> u64;
    /// Withdraw the exact domain before returning its resources.
    fn domain_retire(domain: u64) -> u32;
    /// Transfer execution, or return a status if the target cannot run.
    fn context_switch(target: u64) -> u32;
    /// Release a terminated generation, not its successor.
    fn context_release(target: u64) -> u32;
    /// Enable the board's timer interrupt.
    fn device_write32(bank: u64, offset: u64, value: u32) -> u32;
    /// Program the timer's absolute deadline.
    fn device_write64(bank: u64, offset: u64, value: u64) -> u32;
}

/// Unexpected status means the boot contract is broken. Never try a guessed handle.
fn require(ok: bool) {
    if !ok {
        core::arch::wasm32::unreachable();
    }
}

/// Give one worker a turn. The OS learns that it stopped, not why it stopped.
fn turn(worker: u64, timer: u64, deadline: &mut u64) -> bool {
    *deadline = deadline.wrapping_add(160);
    // SAFETY: the machine checks both the device binding and the target at issue.
    unsafe {
        require(device_write64(timer, 8, *deadline) == 0);
        let status = context_switch(worker);
        require(device_write64(timer, 8, u64::MAX) == 0);
        require(status == 0 || status == 2);
        status == 2
    }
}

/// Retiring a domain and releasing its context are distinct checked operations.
fn reclaim(domain: u64, worker: u64) {
    // SAFETY: neither request accepts a pointer or exposes the old worker's data.
    unsafe {
        require(domain_retire(domain) == 0);
        require(context_release(worker) == 0);
    }
}

/// B's place in the queue is offered once to a new program, admitted after boot.
pub fn run(a: u64, b: u64, da: u64, db: u64, launch: u64, c: u64, enable: u64, timer: u64) {
    // SAFETY: enable is a boot-supplied handle for one controller register.
    unsafe { require(device_write32(enable, 0x10008, 1) == 0) };
    let mut deadline = 0;
    let mut a_live = true;
    let mut other = b;
    let mut domain = db;
    let mut turns_left = 16;
    while a_live || other != 0 {
        if a_live && turn(a, timer, &mut deadline) {
            reclaim(da, a);
            a_live = false;
        }
        if other == 0 {
            continue;
        }
        // A replacement need not cooperate. End its lease after a bounded number of turns.
        if turns_left == 0 || turn(other, timer, &mut deadline) {
            reclaim(domain, other);
            if other == b {
                // SAFETY: boot reserved a launch ticket and a separate future root handle.
                unsafe {
                    domain = domain_create(launch);
                    require(domain != 0);
                    // The old reference must not activate the successor in the same slot.
                    require(context_switch(b) == 1);
                }
                other = c;
            } else {
                other = 0;
            }
        } else if other == c {
            turns_left -= 1;
        }
    }
}
