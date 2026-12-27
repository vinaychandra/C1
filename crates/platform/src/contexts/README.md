# Protected contexts

`contexts.rs` owns identities, current authority, dispatch eligibility, and
fault/IRQ associations. It does **not** own CPU registers, stack contents,
physical backing, or controller registers. Read its module rustdoc first, then
follow `lifecycle.rs`, `faults.rs`, `irq.rs`, and `launch.rs` for each transition.

## From admission to execution

1. Create one `Contexts` system with a feature mask per core. Serialize all cores
   through the same owner or mutex; never clone or restore it to replay a continuation.
2. Use `provision_domain`, `provision_authority`, `provision_context`,
   `provision_route`, and `bootstrap` only for trusted boot setup. `finish_boot`
   closes setup; executing management operations also close it.
3. After boot, `approve_context` binds owner approval to validated entry,
   argument, and stack identities. `create_context` consumes approval only on
   successful publication. Cross-domain creation needs explicit scoped power.
4. For a new domain, trusted `admit_launch` records an approved contract, including
   after boot. `create_domain` needs launch-scoped authority and consumes the plan
   atomically, producing an empty-authority domain and suspended root. Creation
   grants neither the creator nor the new domain implicit management powers.
5. Grant permitted authority before the recipient's first execution, then use
   `switch` with current scheduling authority. `yield_now` instead follows the
   designated scheduler route. Successful ordinary dispatch enables interrupts;
   refusal preserves masks.

`ContextSpec` identifies the approved entry, arguments and stacks. It cannot
supply a raw PC or a stack snapshot. The host must validate the package and
ensure the stack allocations do not overlap. `Contexts` checks for nonzero
identifiers and reuse of a live stack ID, not physical memory ranges.

## Authority and lifetimes

Permissions pair a power with an exact domain, core, launch, or explicit
`AllDomains` scope. Every operation checks current authority. Surrender affects
siblings and saved contexts immediately, and exclusions prevent broad grants
from restoring surrendered subscopes. Earlier independent delegations survive.
Requests use captured scalar values, never reread mutable guest request buffers.

Context handles encode a 32-bit slot and 32-bit generation. Only explicit release
of an authorized terminated lifetime permits reuse; exhausted generations are
abandoned. Domain ownership never changes. Keep identities within their original
protection system, including across core-only resets.

`exit` irreversibly retires an ordinary worker, then dispatches its scheduler or
local idle context. No destination means fatal `0x0c`, not a returning refusal.
`retire_domain` additionally requires trusted completed resource withdrawal.
Inspect affected cores afterward: a successful status does not mean the caller
is still running. `state`, `current`, `masks`, and `fatal_reason` are host diagnostics.

## Fault recovery

The CPU preserves the fault PC and committed effects before `raise_fault`.
If the domain's handler is free, it receives the fault immediately. If it is
busy, the worker waits and cannot run. Without a live handler, the worker
terminates. If a handler fails, the worker it was helping also terminates;
other pending faults remain available to a replacement.

`event_read` is current-handler-only and non-consuming. Absent fields return
zero/UNAVAILABLE; valid zero returns zero/SUCCESS. A registered idle recovery
handler can `accept_fault` for a deferred same-domain occurrence. Route changes
affect future delivery, never redirect an already accepted event.

`resolve_fault` consumes an exact occurrence, not a worker reference as proof.
Retry requires immutable safe-restart classification and trusted `Repair::Complete`;
it unblocks the worker without switching. Language outcomes never retry. The CPU
must reject invalid trap causes and mark holes, IPC accesses, uncertain writes,
and unsafe preservation failures nonrestartable. Physical diagnostics redact
INFO_0 and normalize restart bit 6 in INFO_1.

## IRQ adapter contract

At an instruction boundary, check `irq_ready`, call `request_irq`, and commit the
controller claim **only with a successful transfer**, under one serialized boundary.
Do not issue an instruction between readiness and acceptance. Source zero is valid.
Preserve the interrupted CPU state and resume the resident IRQ context without
resetting its stack or pushing event arguments.

IE and IA are core-local, never worker state. `irq_return` consumes the exact
interrupted suspension; migration and resuspension make it stale. `irq_schedule`
selects the designated scheduler or local idle. Successful final dispatch closes
IA and sets IE; check acceptance again before the selected worker's next fetch.
The same persistent handler may immediately receive another episode.

IRQ diagnostics expose cause `1<<63`, captured source in INFO_0, and zero INFO_1.
Reads neither claim nor complete devices. IRQ faults route to synchronous recovery;
approved `irq_retry` restores the original handler with IA and its captured source
intact. Losing required recovery contains only that core with reason `0x0b`.

## CPU and resource responsibilities

- Commit adapter-owned CPU state atomically with transitions. SWITCH/YIELD save
  successor PC and SUCCESS; final IRQ dispatch saves the handler's successor for
  its next episode. Recovery retries the faulting operation; EXIT has no successor.
  Preserve progressive effects, without replaying moves or completed device writes.
- Report preservation/load failures through `contain`, rather than pretending
  a transfer completed. This module performs no physical reads or writes.
- Complete content-preserving repair and recheck resource authority before retry.
  Serialize grant withdrawal, drain, and clearing before `Withdrawal::Complete`.
  This module does not allocate stack backing, revoke resource grants, or clear memory.
- Keep controller arbitration, completion, WAIT/wakeup eligibility, reset, and
  memory coherence in their owning subsystems. These unit tests cover context
  state and ordered interleavings, not end-to-end CPU/device behavior.

## Run the focused tests

From the repository root:

```sh
cargo test -p c1-platform contexts::
```

The module can also be exercised without the platform crate (crate-private adapter
hooks may produce unused-code warnings in this standalone build):

```sh
rustc --edition 2024 --test crates/platform/src/contexts.rs -o "$TMPDIR/c1-ctx-tests"
"$TMPDIR/c1-ctx-tests"
rustc --edition 2024 --crate-type lib crates/platform/src/contexts.rs -o "$TMPDIR/libc1_contexts.rlib"
```

`authority_tests` covers current grants and surrender; `lifecycle_tests` covers
retirement and release; `fault_tests` and `boundary_tests` cover event ownership,
exhaustion, and isolation. `irq_tests` exercises exact return and persistent
episodes, while `launch_tests` checks one-shot publication and refusal atomicity.