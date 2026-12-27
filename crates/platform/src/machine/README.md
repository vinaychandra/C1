# Native single-core machine adapter

`c1_platform::machine::Machine` retains a real `c1_cpu::Cpu` per protected
`ContextId` and delegates transitions to `Contexts` and register effects to
`Devices`. There is no second instruction evaluator, scheduler, or controller.
The adapter executes core 0 only. Its fields, inspection, provisioning and
failure injection are trusted development APIs, not guest exports.

## Running and provisioning

```sh
cargo test -p c1-platform --locked
cargo test -p c1-platform --test machine --release --locked
cargo clippy -p c1-platform --all-targets --locked -- -D warnings
```

Construct `Contexts` and `Devices`, provision domains/authority, then call
`Machine::provision(domain, spec, image, export, args, config)` for each resident.
It constructs/preflights the CPU before publishing the context and retains its
immutable domain, image, stack capacity and role. Tokens and images must already
be admitted by the trusted host: this is not package admission or image sealing.
Set routes and bootstrap through `machine.contexts` before first execution.
Provision device banks with actual domain lifetime IDs. Do not reset, replace,
claim through, or independently dispatch the two component models while stepping;
such host operations can violate the adapter contract. External events use
`devices.pend`, `set_input` or `advance_ticks` between `step()` calls.

A step is either one native instruction/progressive CPU quantum, an IRQ boundary
acceptance, or a stopped observation. Acceptance precedes next fetch, including
immediately after final IRQ dispatch. An acceptance itself executes no word and
pushes no arguments. `Step` is a trusted trace, not a guest diagnostic ABI.
No timer ticks advance implicitly: the test driver determines virtual time.

## Opt-in authoritative linear memory

Use `Machine::with_memory(contexts, devices, page_budget)` to allocate an
Ownership service. For each context domain, `memory_domain(domain)` creates (or
returns) its immutable association with a distinct Ownership domain. The two
services have different identity spaces: never infer one ID from the other.
Through the trusted `ownership_mut()` API, create ordinary memories or windows,
initialize bytes, issue grants and map slots. Then call
`provision_mapped(domain, spec, image, export, args, config, bindings)` with one
binding per image memory index. Admission checks the binding holder, declared
address width, minimum extent and maximum possible extent before publishing a
resident. Bindings cannot be replaced after admission. Foreign bindings refuse
even if their shape and rights match.

Mapped CPUs allocate **no local linear-memory byte vectors** (`Cpu::memories` is
empty). All scalar and atomic instructions, inline and extended, are decoded by
the existing CPU evaluator and sent through a borrowed data port to Ownership's
existing checked load/store/RMW methods. There is no second decoder, permission
cache, copied backing or synchronization step. Native i32 addresses are narrowed
before checked address-plus-offset arithmetic; results retain native extension
rules. Checks preserve bounds → atomic alignment → binding rights → ascending
page priority, and all pages are checked before a split store writes anything.

Host map/revoke/surrender/reacquire/remap/growth operations are serialized
between `step()` calls. Subsequent native accesses consult the current service
state. Two residents may share an ordinary object within their domain, or access
the same backing across domains through grants and borrowed windows. Atomic RMW
is one serialized Ownership call, including both read and write authorization;
this is single-core simulator ordering, not multicore coherence evidence.
Linear failures use the existing fault handoff, preserve the CPU PC/operands,
retain fault-time instance identity (M7), and are non-retryable. Reacquiring a
hole does not authorize retry of an already faulted instruction.

This bounded path rejects active image data segments and `Config::memory_policy`
instead of silently applying local initialization/policy to an external object.
The host must initialize approved shared backing explicitly. Mapped MEMORY.SIZE
is not supported in this slice. Images marked `requires_owned_memory` by the
trusted producer (including the private-RAM software bulk fallback) are rejected
before execution; those helpers cannot be rebound to hidden aliases. Mapped SIZE
and all `C1..C6` bulk/data-drop forms currently fault as illegal before effects;
they never fall back to local CPU memory. Guest grant/map/revoke, growth,
wait/notify and other unrelated E030 services are **not** implemented by this
integration. Legacy `Machine::new`/`provision` and standalone CPU APIs retain
their existing independent-memory behavior; selecting them does not exercise
Ownership enforcement. An externally backed CPU requires
`step_word_with_memory`; calling its ordinary stepping API fails closed.

Context-domain retirement and Ownership-domain lifecycle are not yet coupled.
The host remains responsible for ordering both services, withdrawal and cleanup;
do not independently reset/replace either service or use bindings from another
Machine lifetime. The mutable service accessor is a trusted harness interface,
not a guest capability or isolation from arbitrary host Rust.

## Implemented native SYSTEM slice

- `E0010000` IE.EXCHANGE delegates current authority to Contexts then mirrors IE.
- `E0000000` WAIT is authorized for a resident `Role::Idle(0)`. It always returns
  early, with no stack/mask/claim effect; `Step::Wait.ready` reports current wake
  eligibility independent of IE. There is no parked host thread or sleep race.
- `E0030000` SWITCH resolves an installed context lifetime, never a guest PC.
- Successful SWITCH and YIELD enable delivery before the target's first fetch.
  Refusal preserves both masks and leaves pending sources unclaimed.
- `E0310000..0004`: YIELD, EXIT, IRQ.RETURN, IRQ.SCHEDULE and IRQ.RETRY.
  Status-returning transfers commit caller PC+4 and SUCCESS before later issue;
  refusal commits its status locally. EXIT has no successor. Root CPU return
  also retires the worker through Contexts. Private CPU frames are never rebuilt.
- `E0320000..0005`: current-handler event reads, including zero/SUCCESS versus
  absent/UNAVAILABLE, with no implicit claim or completion.
  Linear faults capture the resident instance's opaque lifetime ID before
  handoff. Each resident owns an independent instantiation, even for shared code.
- `E0330000..0007`: synchronous checked register reads/writes using the current
  resident's domain, assignment lifetime, byte offset and native width/direction.
  Denials return status without issue; physical failures preserve operands/PC.
  Confirmed stop writes have no successor or success result.
- `E0300050`: FAULT.ACCEPT by the registered, free recovery handler for a pending
  worker in its domain. Null, stale, unauthorized and duplicate attempts return 1.
- `E0300051`: FAULT.RESOLVE; retirement or retry approval by the accepting handler.
  Guest mode 1 is not repair evidence. The only adapter-provided retry evidence
  is the explicitly repaired simulated instruction-bus failure below.
- CPU.INFO and all non-SYSTEM execution use the existing CPU evaluator.
  Other SYSTEM requests are intentionally unsupported and fault as illegal;
  this is not a complete production implementation of every checked service.

Words are validated before SYSTEM operand access. Input availability, output
space, and successor arithmetic are checked before side effects or dispatch.
Resident absence causes fatal containment, not a reconstructed continuation.

## Recovery injection

`inject_fetch_failure(id, pc)` installs a deterministic failure for an admitted
native word. Fetch reports PHYSICAL_ACCESS_FAULT (instruction source, BUS_ERROR,
read+fetch, four bytes, safe restart), preserving the CPU. The map remains failed
until `confirm_fetch_repair(occurrence)` checks the current accepting handler's
exact occurrence, removes that failure and records trusted repair evidence.
Only then can native FAULT.RESOLVE approve retry. Native IRQ.RETRY restores the
original IRQ CPU at its faulting PC while IA and the captured source persist.
This is a simulated instruction bus, **not a measured hardware bus failure**.
CPU/page/stack/device failures have no repair implementation here and cannot
obtain this evidence. Delayed unaccepted injected faults have no repair route in
this slice. Fatal recovery does not complete controller sources or reset devices.

## Verified observations

`tests/machine_memory.rs` drives real native words through mapped CPUs: shared
backing across native YIELD, cross-domain grant aliases and atomic publication,
revocation before the next native load, all scalar shapes in both encodings,
all extended atomic variants with neighbor-byte preservation, admission refusals,
wide overflow and record faults, split fault priority/no partial writes, holes
and zeroed reacquisition, and fail-closed unsupported paths. The M7 delayed
acceptance test in `tests/machine.rs` runs with both legacy and mapped instances.
These are bounded integration observations, not full C1 conformance.

`tests/machine.rs` uses raw C1 images, not translated Wasm or a mock CPU:

- Timer IRQ at all six boundaries surrounding the five-word `7 + 5`, then `* 3`
  calculation; worker PC/stack/depth preserved and result 36 after return.
- Native IRQ loop disables timer, explicitly reads captured source, completes
  the controller source and returns. Sixteen balanced episodes retain exactly
  one saved success slot, with no worker instruction between episodes (Q5).
- Source zero stays captured after completion and pending changes; another source
  is accepted before selected worker fetch and with no injected arguments (Q6).
- Failed stale return keeps IA and first event; native IRQ.SCHEDULE uses idle
  fallback, then a pending source wins before idle fetch (Q1/Q5). To stale the
  exact suspension, this test uses serialized remote Contexts transitions, **not
  second-core native execution or a multicore coherence claim**.
- Native recovery reads occurrence, resolves and retries a repaired fetch fault;
  absent repair refuses. Recovery fault causes fatal containment (Q1).
- Nested ordinary call frames survive IRQ; actual SWITCH/YIELD success results,
  EXIT and root retirement, denied device/role operations, current-domain bank
  checks, malformed decode ordering, status-space preflight, missing residents,
  physical fault diagnostics and IRQ-before-fetch-fault ordering are exercised.

## Explicit limits

- No production image admission, dynamic context creation, physical stack repair,
  mapped bulk/wait operations or guest ownership-management services, DMA,
  posted/uncertain writes, host parking, multicore CPU execution or reset
  integration. Globals/tables remain private; legacy CPUs retain local memory.
- Context IDs are lifetime typed identities. The public host inspection APIs are
  not isolation against arbitrary host Rust and must not be exposed to guest code.
