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

## What the host still does

The [board](../../crates/lab/src/first_boot.rs) starts from a cold, preconfigured
machine, not a firmware loader. It installs two application domains, one OS domain,
separate contexts and routes, and a two-word native idle loop. The OS has scheduling
and release rights for just those application domains and write access to three
registers. The applications have no system imports or management grants.

After bootstrap the host steps the machine, advances virtual time and records events.
It does not select a worker or complete an interrupt. A missing grant or invalid
handle is not repaired by the host. This is a bounded demo: a single timer source,
no dynamic loading, no general fault recovery and no domain or physical-page reuse.

For the [next milestone](../../docs/roadmap.md), replace the fixed roster with a
post-boot launch. Creation returns a domain ID, but dispatch needs a context ID.
Trace how the authorized scheduler obtains it without reading private state or
relying on the lab's host-only root lookup.
