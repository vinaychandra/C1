# A service call across domains

How do you know the caller really got an answer? Stop **after B writes 42**.
The debugger can see it, but A hasn’t accepted anything yet. Step once more
with **Next message**. Now A has read the reply, checked its tag and withdrawn
both grants. Only then does `42` appear under **Results accepted by A**.

## Try it

Start [C1 Lab](../../README.md#run-the-lab) on macOS and open
[Phase 2 · Service call](http://127.0.0.1:7321/boot#ipc). Choose **Next message**
for the exchange, **Next event** for individual grants and switches, or **Run
to IRQ** to catch B in the middle of multiplying. Select a past event to replay
that instant. **Reset** keeps the board settings; **Start new board** applies edits.

The first call asks for `6 × 7`. The second asks for `7 × 7`. Change the
second-call mode to see why the caller checks its mailbox on every wakeup.

| Second call | What to look for |
| --- | --- |
| Normal reply | A accepts `42`, then `49`. B returns `2`, the number served. |
| Stale reply tag | B posts `42` with tag 1 again. A rejects it and waits for tag 2. |
| Revoke access | After B maps both pages, A cancels and revokes them. B’s late store faults (`0x24`). |
| Service failure | B traps before publishing. A stops waiting after 24 unsuccessful checks and withdraws access. |

The last two cases leave **one** accepted result. A reports cancellation or
timeout, never a made-up product. A timeout measures turns, not elapsed time;
it proves neither why B stopped nor that earlier work was undone.

```sh
cargo run --locked -p c1-lab -- first-boot --ipc stale 6 7
```

The CLI accepts `normal`, `stale`, `revoke` or `failure`, followed by an optional
pair of unsigned 32-bit numbers. Addition and multiplication wrap at 32 bits.
Try `stale 0 0`: both products are zero, yet A still rejects the old reply.

## What crosses the boundary

The [client](client.rs) owns the mailbox. The [service](service.rs) has its own
stack and sees the following pages through a checked window. The
[scheduler](scheduler.rs) can run either worker but has no mailbox binding.

| Page | B’s access | Contents |
| --- | --- | --- |
| 0 | Its own private memory | B’s compiler stack; never A’s page zero |
| 1 | Read-only at boot | Grant handles, request number and acknowledgments |
| 2 | Read-only per call | The two operands |
| 3 | Write-only per call | Readiness marker and tagged product |

A publishes the request number **last**. B maps the two fresh grants, reads
the operands and writes the request number and product together in one aligned
64-bit word. A reads that word once per check. A zero tag means no reply;
a zero product is just a number. The initial premature wake and timer interrupts
exercise the same check. Releasing a local slot and revoking a grant are
separate operations. The OS retires both domains after the workers exit.

This is one outstanding call on one simulated core. The guest code uses volatile
accesses to keep the transfers visible, not as multicore synchronization.
The tag distinguishes the two calls; it cannot force an authorized service
to tell the truth. Each grant covers a **whole dedicated page**, not a slice of
a private heap. The host provisions the board and reads the trace; it never
copies a request or reply between workers.

The [native tests](../../crates/lab/src/first_boot/tests.rs) interrupt both sides
of publication and try forbidden loads and stores. A control runs without the
debugger and changes only B’s reply. A returns the altered value.
