# Checked-request boundary tests

Start in [`request_boundaries.rs`](../request_boundaries.rs). Its 26-entry
manifest comes from DRAFT2-ISA §6.3, not from machine dispatch or the ISA
decoder. Follow [`effects.rs`](effects.rs) for valid-plan controls that would
fail if every request simply refused.

A fault leaves the request's PC and operand stack intact. A refusal retires
the instruction: it consumes the request operands, writes the generic refusal
result, and advances the PC. An IRQ before issue sees the inputs; an IRQ after
commit sees the result. Neither observes a partially applied stack effect.

## Every manifest form

- Raw E030 execution with null, all-ones and high-bit unresolvable operands:
  exact consumed inputs, zeroed non-status outputs, status 1, preserved lower
  canary, successor PC and current running context.
- Every input shortfall, preserving operands and faulting PC.
- Exact-capacity preflight: DOMAIN.CREATE needs an extra output slot; other
  forms fit their net stack effect. A separate missing-launch test establishes
  output-preflight priority over request refusal.
- Injected fetch failure with complete or absent inputs, preserving PC/stack.
- Pending real controller IRQ before an injected request-fetch failure.
- Two native IRQ episodes around normal refusal: one before issue and one
  after commitment. The handler completes source zero using E033 and returns
  using IRQ.RETURN; its persistent stack is checked after both episodes.
- Nested CALL, request, IRQ, RETURN.PLACED and caller continuation: checks that
  operand FP and private return continuation survive interruption.
- A callee with no available operands cannot consume sufficient caller slots
  below its FP, including after an IRQ episode.

## Valid effects and meaningful refusals

- DOMAIN.CREATE: immutable approved launch; IRQ before/after commit; suspended
  resident root; explicit consumed-launch refusal; actual root execution.
- DOMAIN.CREATE: valid launch survives fetch failure, underflow and output
  overflow. An authorized recovery context successfully issues that same
  one-shot launch, proving the failed attempt did not consume it.
- DEVICE.ASSIGN: sealed exact bank approval; IRQ before/after commitment;
  real timer frequency read; DEVICE.WITHDRAW closes access; spent approval
  refuses on replay.
- DEVICE.WITHDRAW: old assignment is actually retired and replaced via native
  requests. IRQs surround stale withdrawal; old access stays denied and the
  new assignment stays usable.
- AUTH.DROP: the native IRQ handler drops Devices authority while a valid
  assignment request is suspended. Resumption returns generic refusal;
  another authorized context succeeds with the unchanged approval, proving
  refusal neither consumed it nor reserved the bank.
- MEMORY.PUBLISH: sealed growth plan; IRQ before/after commit; published size,
  original data and sampled zeroed suffix checked through authoritative
  Ownership; explicit consumed-plan refusal.
- MEMORY.PUBLISH: foreign-domain use of a valid owner plan refuses across IRQ
  boundaries without growth; its actual owner subsequently succeeds.

## Explicit limits

The manifest covers common boundaries, not every combination of success,
stale handles, authority and faults. All-ones and high-bit inputs are
**unresolvable**; only a handle that was live and then retired tests a stale
lifetime. Generic fetch and underflow cases check architectural state. The
valid-launch recovery cases also show that a fault leaves the approval usable.

The generic suite reuses no production dispatch table. The [family suites](../../../../docs/conformance.md#additional-checked-request-and-differential-tests)
add real two-sided IRQs to successful operations, including those that need
an accepted fault, outstanding image lease or aliased table backing.

IRQ injection is deterministic and serialized at instruction boundaries. It
does not test multicore interleaving, mid-service preemption, DMA, or physical
write failures. Host provisioning and inspection are trusted; guest requests
and IRQ handlers execute native instructions.

## Verification

Run `cargo test -p c1-platform --test request_boundaries --locked` for the
manifest and `cargo test -p c1-platform --locked` for all family suites.
Repeat with `--release` to check optimized execution.
