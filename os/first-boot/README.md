# First Boot

Watch two programs take turns without asking either one to yield. The scheduler
and timer handler are Rust programs compiled to Wasm and translated to base C1.

On macOS, with Rust and the lab's [compiler sandbox](../../crates/frontend/README.md):

```sh
rustup target add wasm32-unknown-unknown
cargo run --locked -p c1-lab -- first-boot
```

## Follow the machine in the browser

Start [C1 Lab](../../README.md#run-the-lab) and choose **First Boot debugger**.
Opening this view starts a new board, separate from the program editor. The
browser and CLI run the same machine. Neither uses a prerecorded trace.

1. Choose **Run to IRQ**. Note A’s saved PC. **Back** crosses interrupt acceptance:
   A is active again, but the timer tick hasn’t changed. **Step C1** accepts the IRQ again.
2. Choose **Next event** to see the handler disarm the timer, then again to complete
   the interrupt. One more event takes you back to the scheduler.
3. Select **App B** to inspect it. Click its highlighted C1 word to set a breakpoint.
   Select B again to follow the CPU. **Run to idle** now stops at B’s entry, before
   its first instruction. A can execute the same code without hitting B’s breakpoint.
4. Continue to idle. Select an earlier event to replay up to that boundary, or
   **Download trace** to save the current event history as JSON.

The command box accepts `event`, `irq`, `run`, `isa`, `wasm`, `source`, `back`
and `reset`. It controls the debugger, not a shell. Inspections are read-only.
See the [system debugging API](../../docs/contracts.md#first-boot-system-debugger)
to drive the same stops from another client.

## Read the trace

1. The [scheduler](scheduler.rs) enables timer source zero, sets a deadline
   and executes `CONTEXT.SWITCH` to A. A successful switch enables interrupts.
2. At tick 128 the timer interrupts A. The [handler](interrupt.rs) disarms the
   timer before completing source zero. `IRQ.SCHEDULE` hands control back to the
   scheduler, which selects B. The next interrupt resumes the same handler.
3. Compare A’s interrupted PC with its next resume PC. The machine kept A’s
   stacks while B ran. Both domains execute [the same code](application.rs)
   with different inputs. A sums 1 through 32 and B sums 1 through 24.
4. A root return terminates that worker and dispatches its scheduler. The next
   attempt to switch to the worker reports `TERMINATED`. The scheduler releases
   the context. Once both are gone, it returns and the idle loop executes `WAIT`.

The host trace shows results **528** and **300**. Those are debugger observations,
not data passed to the scheduler. Addresses and instruction counts can vary with
compiler versions. This board uses absolute deadlines spaced 128 ticks apart,
including OS instructions. The interval is not a promise of equal application time.

## Replace a failed application

Choose [Phase 1 · Lifecycle](http://127.0.0.1:7321/boot#lifecycle) and **Run to loader**.
The [second scheduler](lifecycle.rs) uses 160-tick deadlines. A was interrupted,
[B](faulting.rs) wrote `A5A5A5A5` into its private page and trapped, and A resumed.
B has no local recovery handler, so the processor terminated just that worker.
The OS saw `TERMINATED` on its next switch to B, retired the domain, and released
the context. Only the host debugger sees the fault details and memory marker.

1. Edit the [sample](replacement.rs) or paste a new `pub fn run() -> u32`.
   Choose **Admit program**. The lab compiles it now. No CPU time passes and C
   cannot run yet. A compile error leaves the board paused for another attempt.
2. Choose **Next event**. The scheduler executes `DOMAIN.CREATE`. C is suspended
   in a fresh domain. Compare the same four bytes in the debugger: the sample
   sees `00000000`. A program with initialized data can see its own bytes there.
3. Advance one event. A switch with B’s old handle returns `UNAVAILABLE` even
   though C occupies the same slot. **Run to IRQ** to catch the sample in flight.
4. **Run to idle**. A returns `528` and C returns `820`. Change `let mut next = 40;`
   to `let mut next = 36;` on a fresh board: only C’s result changes, to `666`.

**Reset** replays the accepted input at its original boundary. **Load fresh board**
discards it. The CLI accepts an optional source file after `--lifecycle`:

```sh
cargo run --locked -p c1-lab -- first-boot --lifecycle os/first-boot/replacement.rs
```

This board accepts up to 16 KiB of Rust source, no system imports, a single
private 64 KiB page and a no-argument Wasm `i32` result. A replacement that
traps loses its worker. One that never yields loses its domain after 16 turns.
Neither case fabricates a result or prevents the OS from reaching `WAIT`.

## What the host still does

The [board](../../crates/lab/src/first_boot.rs) starts from a cold, preconfigured
machine, not a firmware loader. It installs two workers, the OS, routes and a
two-word idle loop. The host advances the clock and observes execution. Guest
code chooses the next worker and acknowledges interrupts.

Lifecycle reserves a single future slot, not C’s code. At boot the OS receives
a launch ticket, the future root handle and separate, narrowly scoped rights.
`DOMAIN.CREATE` still returns a domain ID, not a context handle. Scheduling
uses the reserved handle only after publication. No new opcode is needed.

Trusted admission runs on the host, not on a simulated translator core. It
overwrites B’s actual private allocation with C’s zero-based initial image.
The [native tests](../../crates/platform/tests/machine_successor.rs) check the
allocation identity and every byte. This demonstrates simulator reuse, not
physical hardware erasure or a general-purpose memory allocator.
