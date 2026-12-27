# Native machine adapter

Each context has its own `Cpu`. When an interrupt arrives, `Machine` selects
the handler's CPU and leaves the worker's stacks in place. A half-finished copy
can resume without overwriting the bytes it already moved.

## What one step does

`Machine::step` checks whether the core has stopped and whether it can take
an interrupt. If `Contexts` accepts the interrupt, the step returns
`Step::Interrupt` without running a word or pushing arguments. Otherwise
the machine checks for a pending wait before it fetches the next word.

The CPU runs ordinary instructions and `CPU.INFO`. For a protected request,
the machine checks the input slots, space for the result and the next PC
before it asks whether the caller has permission.

Consider `SWITCH`. On success, a different CPU runs next, but the **caller**
gets the success status and the address of its next instruction. An interrupt
can arrive before the new worker runs. A refusal leaves the caller running
with a status code. A stack fault leaves the original operands untouched.
`EXIT` and a confirmed stop write never return a result.

A `Step` is a host observation. It may describe only part of a bulk operation.
The host advances the clock and supplies external events between steps with
`advance_ticks`, `pend` or `set_input`. Do not reset or dispatch individual
services behind the machine's back.

## Provision storage and authority

- **Private storage:** construct `Contexts` and `Devices`, provision domains and
  authority, then use `Machine::provision` with an admitted image, export, arguments,
  and stack configuration. Configure routes and bootstrap through `contexts`.
- **Authoritative memory:** use `Machine::with_memory` with a page budget. Obtain
  each context domain's distinct ownership-domain ID through `memory_domain`,
  initialize approved objects through `ownership_mut`, and pass one immutable
  binding per image memory index to `provision_mapped`. Never infer IDs across the
  two services. Admission checks holder, address width, and extent compatibility.
- **Grant sends:** configure both memory-domain associations and an
  `allow_grants(sender, recipient, ceiling)` policy. No sends are allowed by
  default. Policy changes affect new sends, not existing grants; raw handles
  identify objects but do not confer authority.

Mapped CPUs have no local linear-memory byte vectors. The borrowed port in
`memory.rs` checks current ownership on each scalar, atomic, or bulk access rather
than caching permissions. Progressive copy retains its original source across
aliases; revocation stops continuation without replaying committed writes.
Active data segments, `Config::memory_policy`, and images requiring owned memory
are rejected on this path. Initialize shared backing explicitly through the host.
Private `Machine::new`/`provision` execution does not exercise ownership enforcement.

## Checked requests: where to read next

The SYSTEM dispatcher in `machine.rs` handles all 26 proposed `E0 30` request forms.
Host approvals capture exact operands; live authority and resource checks still
run at issue. Ordinary refusal consumes inputs, returns status 1, and zeroes any
handle result. Raw decode and stack faults occur before request effects.

| Module | Request contract |
| --- | --- |
| `domains.rs`, `creation.rs` | DOMAIN.CREATE and CONTEXT.CREATE publish preflighted private worker CPUs from one-use plans. ROUTE.BIND changes future dispatch. |
| `management.rs` | AUTH.GRANT/DROP use registered permission meanings. MEMORY.PUBLISH, PAGE.REACQUIRE, and MAP.PUBLISH require exact version-bound backing plans; PAGE.SURRENDER does not. |
| `grants.rs` | GRANT.ISSUE/DELEGATE check recipient policy; WINDOW.MAP, WINDOW.RELEASE, and GRANT.REVOKE use ownership checks. Revoked slots remain reserved until exact-ID release. |
| `images.rs` | IMAGE.SEAL, INSTANCE.BIND, BIND.REPLACE, and OBJECT.RETIRE manage approved launches and versioned bindings. Replacement affects future resolution, not resident CPUs; outstanding resolution leases prevent retirement. |
| `stacks.rs` | STACK.EXTEND appends approved backing for the accepted call-entry or tail-check deficit. It leaves the faulting PC unchanged and supplies repair evidence, not retry approval. |
| `tables.rs` | TABLE.BACK installs reserved storage, not visible size. Trusted growth initializes and publishes the suffix; `finish_table_growth` ends the published lease. |
| `banks.rs` | DEVICE.ASSIGN consumes an exact bank/owner/extent/rights approval. DEVICE.WITHDRAW closes access; uncertain writes can quarantine a bank until reset. |
| `lifecycle.rs` | DOMAIN.RETIRE withdraws access after live-use preflight. CONTEXT.RELEASE discards a terminated resident and pending work. Retirement refuses during an active IRQ. |

FAULT.ACCEPT and FAULT.RESOLVE live in the main dispatcher. A guest retry operand
is not repair evidence. Fetch and operand-record failure injection retain the
original resident, PC, and occurrence; `confirm_fetch_repair` or
`confirm_record_repair` must match the accepting handler's current occurrence.
Record repair also requires a readable sealed encoding. A matching stack extension
is another supported repair path. Linear-memory faults remain non-retryable;
reacquiring a hole does not authorize replay of an already faulted instruction.

## Runtime services and limits

`runtime_wait`, `runtime_notify`, and `runtime_advance_time` are trusted software
services, not guest opcodes. A pending wait blocks fetch, but not IRQ acceptance.
Results come from ownership state, leave PC unchanged, and are returned to the
runtime rather than pushed onto the guest stack. The runtime owns its call
continuation; timeout units follow its published monotonic clock.

Core zero owns the controller. `step_remote` admits only `i32.const`, `drop`,
`i32.add`, SWITCH, and YIELD for serialized worker migration/activation probes.
It rejects mapped memory, waits, and unsupported issue before effects. This is not
a parallel coherence model. Image execution uses separate private launches rather
than hot-patching resident CPUs; shared table resources must be attached explicitly
to a live suspended resident. There is no DMA, host parking, physical stack repair,
or isolation against arbitrary host Rust. Fault injections are deterministic model
inputs, not observations of an external bus.

## Run the checks

From the repository root:

```sh
cargo test -p c1-platform --locked
cargo test -p c1-platform --test machine --release --locked
cargo clippy -p c1-platform --all-targets --locked -- -D warnings
cargo doc -p c1-platform --no-deps --document-private-items --locked
```

The platform integration tests exercise native IRQ/recovery boundaries, checked
requests, mapped memory, grants, and lifecycle behavior. The local `memory.rs`
tests focus on dropped data segments and releasing abandoned copy references.
These are bounded model checks, not a claim of complete C1 conformance.