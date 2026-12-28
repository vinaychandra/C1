//! B borrows the request read-only and the reply write-only. It never enters A’s stack.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// Bind the exact loan, page number and rights to an empty slot.
    fn window_map(window: u64, slot: u64, grant: u64, first: u64, count: u64, rights: u32) -> u32;
    /// Free a local slot only when it still names the same grant.
    fn window_release(window: u64, slot: u64, grant: u64) -> u32;
    /// Scheduling a waiting caller is allowed even when the reply is not ready.
    fn context_yield() -> u32;
}

/// The linker puts this zeroed region after the private stack. Admission verifies its address.
#[repr(C, align(65536))]
struct Pages([u64; 3 * 8192]);
static mut MAIL: Pages = Pages([0; 3 * 8192]);

/// Report the first IPC byte, not a host address.
pub fn layout() -> u32 {
    (&raw const MAIL) as u32
}

/// A single aligned transfer samples one word on this serialized, single-core board.
fn read(index: usize) -> u64 {
    // SAFETY: all callers use constant offsets inside MAIL. Window rights are checked by C1.
    unsafe { (&raw const MAIL).cast::<u64>().add(index).read_volatile() }
}

/// Publish one word without letting the compiler merge or cache mailbox accesses.
fn write(index: usize, value: u64) {
    // SAFETY: all offsets are in MAIL. These guests never hold a reference across a handoff.
    unsafe {
        (&raw mut MAIL)
            .cast::<u64>()
            .add(index)
            .write_volatile(value)
    }
}

/// A resumption says nothing about whether a message is ready.
fn pause() {
    // SAFETY: yield transfers only to the designated scheduler.
    if unsafe { context_yield() } != 0 {
        core::arch::wasm32::unreachable();
    }
}

// Word offsets inside the directory, followed by the two per-call pages.
const PUBLISHED: usize = 0;
const READ_GRANT: usize = 1;
const WRITE_GRANT: usize = 2;
const REJECTED: usize = 3;
const CANCELLED: usize = 4;

const REQUEST: usize = 8192;
const REPLY: usize = 16384;

/// Stop rather than continue with a stale, missing or overprivileged mapping.
fn check(status: u32) {
    if status != 0 {
        core::arch::wasm32::unreachable();
    }
}

/// Shift and add one bit at a time so a timer can interrupt a computation in progress.
#[inline(never)]
fn product(mut x: u32, mut y: u32) -> u32 {
    let mut sum = 0_u32;
    let mut bits = 32;
    while bits != 0 {
        if y & 1 != 0 {
            sum = sum.wrapping_add(x);
        }
        x <<= 1;
        y >>= 1;
        bits -= 1;
    }
    sum
}

/// Handle successive requests. Only the selected second-call exercise disturbs the protocol.
pub fn run(window: u64, mode: u32) -> u32 {
    let mut previous = 0;
    let mut serial = 1_u64;
    while serial <= 2 {
        while read(PUBLISHED) != serial {
            pause();
        }
        let request = read(READ_GRANT);
        let reply = read(WRITE_GRANT);
        // SAFETY: the recipient, page bounds, lifetime and rights are checked on every map.
        unsafe {
            check(window_map(window, 2, request, 2, 1, 1));
            check(window_map(window, 3, reply, 3, 1, 2));
        }
        let operands = read(REQUEST);
        write(REPLY + 1, serial);
        if serial == 1 {
            pause(); // Wake A without a reply. It must check again.
        } else if mode == 1 {
            write(REPLY, previous);
            while read(REJECTED) != serial {
                pause();
            }
        } else if mode == 2 {
            while read(CANCELLED) != serial {
                pause();
            }
            write(REPLY, previous); // Intentionally fault: A has revoked the write grant.
            core::arch::wasm32::unreachable();
        } else if mode == 3 {
            core::arch::wasm32::unreachable();
        }
        let answer = product(operands as u32, (operands >> 32) as u32);
        previous = (serial << 32) | answer as u64;
        write(REPLY, previous);
        // SAFETY: release accepts only the matching lifetime, even after revocation.
        unsafe {
            check(window_release(window, 2, request));
            check(window_release(window, 3, reply));
        }
        serial += 1;
    }
    2 // Number served, deliberately not a product.
}
