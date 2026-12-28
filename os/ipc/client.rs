//! A owns all IPC pages. Each call lends B two of them until completion or cancellation.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// A zero handle means the checked request was refused.
    fn grant_issue_handle(memory: u64, first: u64, count: u64, peer: u64, rights: u32) -> u64;
    /// Cut off all further uses of this particular loan.
    fn grant_revoke(grant: u64) -> u32;
    /// Return to the scheduler without granting it access to our data.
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
const EARLY: usize = 5;
const ACCEPTED: usize = 6;
const ERROR: usize = 7;

const REQUEST: usize = 8192;
const REPLY: usize = 16384;

/// A failed grant must never be published; a failed revoke forbids reuse.
fn withdraw(grant: u64) {
    // SAFETY: this is the exact handle returned by our issue request.
    if unsafe { grant_revoke(grant) } != 0 {
        core::arch::wasm32::unreachable();
    }
}

/// One outstanding call. Results are unsigned 32-bit values; errors use a separate high word.
fn multiply(memory: u64, peer: u64, serial: u64, operands: u64, cancel: bool) -> u64 {
    write(REPLY, 0);
    write(REPLY + 1, 0);
    write(REQUEST, operands);
    // SAFETY: a separate page for each direction, restricted to the designated service.
    let request = unsafe { grant_issue_handle(memory, 2, 1, peer, 1) };
    if request == 0 {
        core::arch::wasm32::unreachable();
    }
    let reply = unsafe { grant_issue_handle(memory, 3, 1, peer, 2) };
    if reply == 0 {
        withdraw(request);
        core::arch::wasm32::unreachable();
    }
    write(READ_GRANT, request);
    write(WRITE_GRANT, reply);
    write(PUBLISHED, serial); // Publish last. A wakeup alone is never proof of a reply.

    let mut remaining = 24;
    let outcome = loop {
        pause();
        let message = read(REPLY);
        let tag = message >> 32;
        if tag == serial {
            break message as u32 as u64;
        }
        if tag != 0 {
            // Remember the rejection so B can send a fresh answer instead.
            write(REJECTED, serial);
        } else {
            write(EARLY, read(EARLY) + 1);
        }
        if cancel && read(REPLY + 1) == serial {
            break 1 << 32;
        }
        remaining -= 1;
        if remaining == 0 {
            break 2 << 32;
        }
    };
    withdraw(reply);
    withdraw(request);
    if outcome >> 32 == 0 {
        write(ACCEPTED, (serial << 32) | outcome);
    } else {
        write(ERROR, outcome >> 32);
        write(CANCELLED, serial); // Cancellation becomes visible only after both revocations.
    }
    outcome
}

/// The second call changes the input and uses fresh grants and a new reply tag.
pub fn run(memory: u64, peer: u64, left: u32, right: u32, mode: u32) -> u64 {
    let high = (right as u64) << 32;
    let first = multiply(memory, peer, 1, high | left as u64, false);
    if first >> 32 != 0 {
        return first;
    }
    multiply(
        memory,
        peer,
        2,
        high | left.wrapping_add(1) as u64,
        mode == 2,
    )
}
