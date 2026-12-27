# C1 native CPU

`c1-cpu` executes C1 words. The translator has already handled Wasm. Start with
`Cpu::new(image, export, args)`, then call `step()` until `result` contains the
root return values. An optional start function runs before the selected export.
Numeric operations use `c1_isa::numeric`; source/debug metadata never supplies
execution results.

## Follow an instruction

1. `Cpu::step` checks the byte PC and fetches a four-byte word from the image.
2. `step_word_inner` validates the word and enabled features before reading
   operands. Extended instructions read checked PC-relative operand records.
3. The selected operation checks its inputs. For a scalar store, `memory.rs`
   checks address arithmetic, bounds, binding rights and every touched page.
   Atomics additionally check natural alignment before permissions.
4. The operation commits bytes and stack effects. Ordinary fallthrough advances
   the PC by four; branches and calls select another PC. A bulk operation can
   commit one quantum while keeping the PC on the same instruction.

Calls preflight both operand and private control capacity before installing a
return record. Tail calls reuse the current frame and must match the exact
preflighted target. Returns cannot treat missing private backing as root exit.
`extension.rs` supplies trusted backing growth for a genuine entry deficit,
without consuming arguments or changing the pending call identity.

## Read a fault before retrying

- A four-byte store at byte 65534 in a two-page memory with page one unmapped
  reports cause `0x22` at byte 65536. All bytes, operands and the PC are unchanged.
  Bounds and atomic alignment are checked before page permissions.
- An entry needing 16 more operand bytes and 24 more control bytes reports
  cause `0x30` with those two deficits. Supplying insufficient backing changes
  neither limit. Sufficient backing repairs the shortage; the recovery handler
  must still approve a retry.
- Bulk FILL/COPY/INIT preflight complete logical ranges but commit bounded
  quanta, at most 256 bytes on the local path without crossing either relevant
  page. A later page fault retains earlier writes and the remaining range.
- `PhysicalFailure::before` rejects the next matching transfer before issue.
  `PhysicalFailure::after_ram_write` instead leaves the write in backing and
  permanently stops the CPU. Repeating a step returns the latched fault rather
  than replaying an unconfirmed write.

## Resources and integration

`Config` provisions stack limits, features, local function bindings, global
binding offsets, owned-memory policy and table backing. This is trusted host
setup, not a guest-accessible bound setter. Owned memories are dense independent
byte arrays; `MemoryPolicy` supplies binding rights and sparse page overrides.

For platform-owned memory, construct with `Cpu::with_external_memory` and pass a
`MemoryAccess` port to `step_word_with_memory`. The platform initializes bytes,
checks transfers and handles hidden aliases during COPY. The CPU retains opaque
bulk continuation state; teardown must release it through `abandon_bulk`.
Already-fetched execution requires the platform to establish fetch authority
and immutable image association. It must not silently fall back to local RAM.

`SharedBindings` makes global/table operations use authoritative shared objects
instead of the CPU's local copies. Re-exported globals retain the defining
allocation and lifetime, not a chain through an intermediary. Dropping an owner
does not revoke exports; explicit retirement does. Reusing retired global
backing creates a fresh identity that stale handles cannot follow.

Shared table growth separates capacity from visible SIZE: acquire a lease,
install backing, initialize every suffix entry, publish the exact target, then
finish. Reservations compare capacity again at commit and preserve intervening
writes. Suspension never releases a growth lease; confirmed termination is a
distinct trusted teardown operation. See `resources/shared.rs` and
`resources/tables.rs` for the lifecycle checks.

## Trust boundary and limits

The public PC, stack, globals and memories are development inspection state,
not a production guest interface. The image is assumed validated and sealed:
static types, reference provenance, legal trusted-template entry, local liveness
and promised stack peaks remain admission obligations.

The core supports scalar/atomic memory, progressive bulk operations, locals,
globals, tables, calls, branches and numeric instructions. CPU.INFO is supported;
other SYSTEM services require the platform adapter and otherwise fault. This
crate does not provide cross-image calls, protected scheduling/IRQ management,
authority management, wait/notify, a general radix walker or a physical bus.
Deterministic physical failures model selected local transfer boundaries, not
all stack traffic or external devices. Single-core atomic steps alone do not
establish cross-core ordering.

Defaults are 1 MiB operand capacity and 24 KiB control capacity. Trusted stack
extension caps each at 8 MiB. Owned linear memory is capped at 256 MiB per
instance and tables at one million entries each. These are simulator budgets,
not ISA limits; memory64 arithmetic remains checked independently of backing size.

## Explore and verify

The crate rustdoc follows execution and resource lifetimes, including private
helpers when requested. Raw-word tests exercise architectural checks without
using the translator's encoder; unit tests cover private call state, stack
extension and shared backing/lifetime invariants.

```sh
cargo doc -p c1-cpu --no-deps --document-private-items --locked
cargo test -p c1-cpu --locked
cargo clippy -p c1-cpu --all-targets --locked -- -D warnings
cargo fmt -p c1-cpu -- --check
cargo test -p c1-lab --test pipeline --locked
cargo tree -p c1-cpu --locked
```