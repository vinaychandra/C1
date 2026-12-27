# Protected context model (C1 M4/M5)

`../contexts.rs` is a dependency-free Rust module, usable both standalone and as
`pub mod contexts;`. It owns protected identities and transition eligibility,
**not CPU register/stack contents or controller registers**. No changes to
`platform/src/lib.rs` are required by this module's standalone tests; the
integrator owns that wiring.

## Reproduce

```sh
rustc --edition 2024 -D warnings --test crates/platform/src/contexts.rs -o "$TMPDIR/c1-ctx-tests"
"$TMPDIR/c1-ctx-tests"
rustc --edition 2024 -D warnings --crate-type lib crates/platform/src/contexts.rs -o "$TMPDIR/libc1_contexts.rlib"
```

The suite contains 24 tests. Tests were run red before their corresponding
implementation slices, then green. Later behavioral regressions exposed and
fixed live stack-token reuse, exact IRQ return to a recovery handler after its
disposition, suspension-counter exhaustion containment, and idle fallback when
the IRQ scheduler is occupied. This is model-level coverage, not a claim that
all §10 CPU/device integration observations have run.

## API and invariants

- `Contexts::new(core_feature_masks)` constructs one coherent protection system.
  Use a single owner or mutex across **all** cores. `&mut self` serializes each
  commitment; two activations of one suspension cannot both succeed. Never
  clone/restore the model to replay a continuation. IDs are typed, nonzero,
  and never repeat. Context references pair a 32-bit slot with a 32-bit
  generation. Only explicit release permits slot reuse. An exhausted generation
  retires that slot permanently; a fresh slot must fit in the low half.
- `provision_domain`, `provision_authority`, `provision_context`,
  `provision_route`, and `bootstrap` are **trusted boot operations**, not guest
  opcodes. Set up all cores before `finish_boot`; any executing management
  request closes provisioning too. A context has one immutable domain for life.
- `Permission { power, scope }` uses typed powers and exact domain, core or
  admitted-launch scopes. `AllDomains` is an explicitly provisioned policy
  range, not a power implied by creation. Coverage checks include narrow scopes
  under that range. Surrender records exclusions so a broad grant cannot restore
  a surrendered sub-scope or be delegated as though that exclusion did not exist.
- `grant(core, recipient, captured_permissions)` checks the actual current
  domain, complete current coverage, recipient ceiling and first-execution
  cutoff. `drop_authority` affects every sibling and saved context immediately;
  previous independent delegations stand. Request inputs are values captured by
  the caller, not addresses of mutable request records.
- `approve_context(core, validated_spec)` records one owner approval bound to
  the exact entry/argument/stack identities and role. `create_context(core,
  approval)` checks owner or scoped creation power and consumes approval only
  on successful publication. A live stack-allocation token cannot be reused.
- `admit_launch(ceiling, validated_root, scheduler)` is a **trusted admission
  hook**, including after boot, not permission for a guest to approve code.
  `create_domain(core, plan)` requires explicit launch-scoped creation authority
  and atomically composes domain creation with its approved initial suspended
  root. It returns `(DomainId, ContextId)`, consumes the plan, grants the creator
  no new powers and starts the new domain with no management authority. Existing
  managers need explicit scheduling coverage, e.g. `AllDomains`, to activate it.
  Install permitted management grants before the new domain first executes.
- `switch(core, target)` returns `Stayed(Unavailable)`, `Stayed(Terminated)`
  only with current scheduling authority, or `Transferred { from, to }`.
  Self/running/stale/incompatible/fault-pending targets are refused. IRQ entries
  and rearmed recovery handlers cannot be consumed by ordinary scheduling.
  Successful SWITCH and YIELD enable interrupt delivery on the dispatching core;
  refusal leaves both interrupt masks unchanged.
- `yield_now` uses only the designated scheduler route. `exit` also implements
  legitimate root return: it irreversibly retires the ordinary worker, dispatches
  scheduler or local idle, or enters fatal `0x0c`. It never returns a refusal.
  Calling nonreturning EXIT from a malformed handler path fatals rather than
  falling through. Nested CPU call depth is immaterial.
- `release_context` needs lifecycle authority and TERMINATED state; subsequent
  uses are UNAVAILABLE, while a retained authorized retired identity is
  TERMINATED. `retire_domain` needs current exact-lifetime termination coverage
  plus trusted completed withdrawal. It retires every context and performs
  mandatory containment/handoffs on affected cores. Its status is a management
  result, **not** evidence that the caller is still running: inspect `current`
  and `fatal_reason` on all affected cores before further CPU issue.
- `bind_route` checks setup scope, destination role and destination authority;
  only the owner can change its fault registration. Fault-route changes affect
  future delivery, not accepted events. Active IRQ episode routes cannot be
  rebound. Unregistering is permitted only for optional fault registration.

## Faults

`raise_fault(core, Fault)` is a **trusted CPU/resource report**, not a guest
request. CPU decode/admission must reject invalid TRAP causes, fabricated
physical faults and asynchronous cause synthesis. `Fault::language` is never
retryable. `Fault::implementation` permits safe-restart only for page/stack/
physical implementation faults; the CPU must mark holes, IPC data accesses,
uncertain writes and unsafe preservation failures non-restartable.
`Fault::physical` forces INFO_0 to zero and normalizes safe-restart bit 6.

The fault is associated with its original worker and, for linear faults, the
opaque original instance identity. No event arguments or stack writes occur.
An available same-domain recovery handler receives it directly; otherwise the
worker remains suspended and unactivatable until acceptance. With no live
handler, the worker retires. A fault in a recovery handler retires it and its
accepted worker, but not unrelated pending workers or already resolved workers.

- `event_read(core, EventField)` is non-consuming, current-handler-only, with
  `{value, status}`. Absent or inapplicable data returns zero/UNAVAILABLE; valid
  zero returns zero/SUCCESS. `EventField::try_from(u16)` rejects unknown encoded
  selectors so the CPU can raise illegal-instruction before operand access.
- `accept_fault(core, worker)` requires an idle, current, authorized recovery
  handler and an unaccepted same-domain pending occurrence.
- `resolve_fault(core, occurrence, Retire|Retry, Repair)` uses the exact current
  occurrence, never a worker reference as proof. Retry requires immutable safe
  restart classification plus trusted completed-repair evidence. It consumes
  the event, leaves the worker suspended and eligible, and does not switch.
  Retirement of the active IRQ continuation enters core-local fatal containment.

## IRQ/device adapter contract

`exchange_ie` checks `InterruptEnable/Core(core)` and returns the prior bool;
any nonzero request sets IE. IE and IA never live in saved worker state.

At an instruction retirement boundary, before next fetch:

1. The device model selects an eligible enabled/pending/not-in-service source.
2. Check `irq_ready(core)`. Under the same serialized boundary call
   `request_irq(core, source_id)` and commit the device claim **only on a
   successful transfer**. Alternatively reserve a claim and roll it back on
   refusal/fatal. Do not allow a controller claim to escape between readiness
   and acceptance. Source zero is valid. Priority/tie rotation/edge coalescing
   belong to the device model, not this module.
3. Save the interrupted CPU state under `from`, then run the resident IRQ
   context `to`; do not push source arguments or reset its stack/entry PC.

`irq_return` consumes only the exact interrupted suspension recorded by this
ongoing episode. If another core ran and suspended the same worker again,
return refuses with IA intact. `irq_schedule` uses the designated ordinary
scheduler or eligible local idle, not a caller-supplied target. Successful final
dispatch preserves the IRQ continuation, closes IA and sets IE together. Before
any selected worker instruction, run the acceptance check again; a second IRQ
may immediately resume the same handler with a new captured source.

IRQ event reads report cause `1<<63`, captured source in INFO_0 and zero INFO_1.
They do not claim or complete a source. Controller completion and pending changes
cannot replace the episode event. Refused dispatch retains it. An IRQ fault
routes to domain recovery; that context reads the synchronous event. After
checked approval `irq_retry` resumes only the original IRQ context on this core,
retains IA, and restores access to the original IRQ event. Losing recovery enters
fatal `0x0b`; no invented device completion or global reset occurs.

## CPU commit adapter obligations / remaining gaps

This module deliberately has no PC, SP, FP, operand stack, call stack, memory
backing or device bus. Its trusted-host APIs are **not** a production isolation
boundary against arbitrary host Rust. Do not expose provisioning, inspection,
`ContextSpec`, `Fault`, `Repair` or `Withdrawal` constructors to guest code.

The integrator must:

- Resolve entry/argument/stack tokens through approved immutable plans; validate
  types, package provenance, actual resident/nonoverlapping allocations, feature
  manifests, launch/start ordering and required return routes before execution.
  The model checks identity-token validity and reuse, not physical extents.
- Keep CPU state externally by ContextId and commit its effects atomically with
  these transitions. SWITCH/YIELD save PC+4 and SUCCESS for later resumption;
  refusal commits its status and successor immediately. IRQ final dispatch saves
  the handler's successor/SUCCESS for its **next** episode; IRQ recovery resumes
  the faulting operation. EXIT has no successor. Fault delivery preserves the
  captured fault PC and existing progressive effects. Never replay earlier moves
  or completed device writes. No diagnostic or return-result auto-injection.
- Report preservation/load failure using trusted `contain(core, FatalReason)`
  with fatal containment rather than pretend a
  context transfer completed. This module models successful state preservation;
  it does not issue physical reads/writes or inject bus failures itself.
- Perform checked stack extension/content-preserving repairs externally and only
  then pass `Repair::Complete`. No raw stack-bound setter or STACK.EXTEND backing
  allocator is implemented here. Recheck current resource authority at retry.
- Serialize actual grant withdrawal/drain/clearing with `retire_domain` before
  passing `Withdrawal::Complete`. Pending evidence changes no target. This
  module does not itself revoke grants, invalidate waits or clear backing.
- Add production CPU SYSTEM decoding and controller coupling. Tests exercise
  context state and ordered interleavings; they do not yet prove native PC/stack
  persistence, actual source claim/completion, Q2 WAIT/wakeup races, Q3 device
  transactions, multicore memory coherence, reset or physical-fault injection.
  No WAIT/sleep API is provided; the device/CPU integration owns wake eligibility.

`state`, `current`, `masks`, and `fatal_reason` are trusted simulator inspection,
not guest snapshot/export interfaces. Keep one model across core-only resets or
otherwise invalidate all old identities; constructing a second model is a new
protection system and is not a way to reset one core while preserving references.

## Coverage anchors

- `authority_tests`: C1/C5/C7/C8 current authority, activation exclusion, captured
  inputs, ceiling/late-grant refusal, broad-scope surrender and independent grants.
- `lifecycle_tests`: C2/C4 retirement, idle/fatal destinations, release and fresh
  identities; domain withdrawal gating.
- `fault_tests` and `boundary_tests`: C3/C6 pending versus accepted faults,
  handler-local diagnostics across preemption, instance correlation, event
  consumption/replay refusal, non-retryable fault classes, replacement recovery.
- `irq_tests`: Q1/Q4/Q5/Q6 model traces, cross-core stale suspension, persistent
  episode acceptance and source zero, recovery and local fatal, IE/IA locality,
  scheduler-to-idle fallback. CPU stack-depth/balance and actual controller
  completion remain integration observations, not claims of these tests.
- `launch_tests`: new domain/root publication, fresh one-shot launch plan,
  no inherited creator authority, launch ceiling and failed publication atomicity.
