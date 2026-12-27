# C1 integrated implementation audit

Read-only review against **DRAFT2-ISA §§1–10, candidate C1, not frozen**. This is a findings report, **not a conformance claim**. Only this file is owned by the audit; prior coverage documents and drafts are unchanged. The reviewed tree is uncommitted integration work. Line references identify this snapshot, not a release.

## Post-audit corrections

The findings below describe the reviewed snapshot. **M7, UI-1 and the missing FAULT.ACCEPT form have since been corrected.** Native tests in `crates/platform/tests/machine.rs` cover two instances sharing faulting code, delayed acceptance in a third instance, scheduler denial, null and duplicate requests. `crates/lab/tests/live.rs` exercises initial, reset, newly set and loop-back breakpoints over HTTP. The executable witness below now asserts the corrected behavior. Other scope gaps remain open.

## Follow-up triage after the checkpoint

| Priority | Status | Next boundary |
| --- | --- | --- |
| High · M4–M7, G1/G2 | [Machine](../crates/platform/src/machine/README.md) executes mapped scalar, atomic and progressive bulk accesses, grants, withdrawal and checked backing plans. | Trusted runtime wait/notify is not a Wasm threads frontend. Reclamation and policy remain host-managed. |
| High · B1/B2, C1, I1/I2 | [Admission](../crates/platform/src/admission/README.md) owns validated packages and versions; native creation consumes a protected approval. Shared bindings and grower recovery have CPU tests. | No unrestricted linker, on-target translator domain or hardware isolation claim. |
| Medium · D3, M2/M3 | [Base helpers](../crates/translate/README.md) cover integer division, a subset of FP, private fill/copy and single-instance indirect calls. Native BULK supports aliased mappings. | Full software FP, no-BULK passive initialization and indirect tail calls remain open. |

See the [executable §10 ledger](conformance.md) for current evidence and residual risks. All proposed checked forms now have native dispatch; the [additional tests](conformance.md#additional-checked-request-and-differential-tests) distinguish trusted setup from actual execution and independent comparison.

The findings and coverage matrix below describe the **original review**, not the later fixes.

## Findings, grouped by scenarios and severity

Severity: **high** = breaks a required integrated execution/protection path; **medium** = bounded observable behavior or missing profile coverage. A **gap** is not presented as an exploit in the deliberately trusted host harness.

### M7 — HIGH defect: native memory faults lose the faulting instance

`crates/platform/src/machine.rs:127–136,239`, `crates/platform/src/contexts/faults.rs:13–20,139–143`.

Native `i32.const 65536; i32.load 0` against a one-page memory faults at PC 4. A same-domain recovery context executing `E0320005` gets `[0,1]` (absent/UNAVAILABLE), not an opaque identity of the faulting instance. All ordinary CPU faults go through `Fault::language`, which unconditionally stores `instance: None`. Consequently even immediate delivery cannot identify the binding position; the stronger M7 two-instance/delayed-delivery case cannot work. This is diagnostic loss, **not** demonstrated cross-domain disclosure.

**Minimum correction:** carry a protected, lifetime-stable instance association from native execution into each linear fault. Do not use a raw MCP, handler instance, or context ID as a substitute. Test two instances sharing code, then deferred acceptance by a third instance.

### C3/C5/C6/C8, G1/G2, M4–M6, B2 — HIGH integration gap: most checked services are not executable

`crates/platform/src/machine.rs:247–262,290–317`; `crates/platform/src/ownership.rs:1–9`; `crates/cpu/src/lib.rs:100–122,157–179`.

Among `E030` requests, Machine only implements FAULT.RESOLVE (`0051`). For example `i32.const 0; E0300050` (FAULT.ACCEPT with null target) is structurally assigned, but produces ILLEGAL_INSTRUCTION rather than ordinary UNAVAILABLE. A real pending worker cannot be accepted through this native form either. AUTH.DROP/GRANT, creation, release, grants, mapping, page surrender and device assignment similarly lack native service paths. Standalone host methods passing tests do not provide these guest transitions.

CPU memories/globals/tables are independently instantiated storage, not wired to Ownership's authoritative objects or shared across resident CPUs. No supplied native binding path can exercise revoke-during-access, alias atomics/waits, or hidden-alias copy. This is an explicitly incomplete adapter, not a claim that an untrusted guest can bypass working ownership checks. Required management services must be supplied before claiming their scenarios; unsupported legal requests must not be mistaken for tested generic refusal.

### B1/B2, C1, S2/S3, I1/I2 — HIGH protection scope gap: trusted host construction is not protected admission

`crates/platform/src/machine.rs:61–92`; `crates/isa/src/lib.rs:74–89`; `crates/cpu/src/lib.rs:8–20,54–73,230–241`; `crates/platform/src/machine/README.md:24–33,114–119`.

The host supplies Image, tokens, entries, bindings and CPU configuration. There is no integrated authenticated package/contract validation, immutable staging/sealing service, current-version binding replacement, production stack privacy boundary or reset-to-native execution path. CPU STACK targets resolve local binding indices and a fixed MCP token, not general cross-instance execution. Bootstrap and context/ownership models are useful partial evidence, not an on-target offline admission system. Public debugger/host inspection is explicitly development-only and is **not itself a production security bypass** under that scope.

**Discriminating missing case:** submit a compatible but unauthorized provider before start, then replace an approved provider while an old native return is live. There is no integrated admission/rebinding API with which to run this B2 case. Merely making fields private would not supply that contract.

### D3, I1/I2, M2/M3, G2 — MEDIUM profile gap: supported Wasm remains a subset

`crates/translate/src/lib.rs:387,424,433–436`; `crates/translate/README.md:13–17`.

Imports, indirect calls, wait/notify, data/element drop and table bulk/growth are rejected. Missing FP/BULK produce admission errors, with no software fallback; no-DIV now has real native-code helpers. Minimal base-target witness: a memory with `i32.const 0; i32.const 1; i32.const 1; memory.fill` passed to `translate_with_features(bytes, 0)` is rejected. §1.1/§5.5 require a base bulk software path. Rejection before publication is safe and intentional, but does not implement the full portable profile. Positive memory growth always failing is a permitted bounded-allocation policy, not independently a defect.

### UI-1 (development debugger; not a §10 scenario) — MEDIUM defect: fresh current-PC breakpoint is skipped

`crates/lab/src/debugger.rs:71–90`; UI address projection at `web/index.html:256–266`.

Compile `(module (func (export "run") (result i32) i32.const 7))`. Initial PC is 0. Set the native breakpoint at 0 and Run. **Observed live API:** `stop="done", steps=2, results=["7"]`, rather than stopping before the first instruction. Execution checks breakpoints only after stepping. Skipping the current PC is appropriate when resuming an already-hit breakpoint, but the implementation does so even for a newly set breakpoint/first Run/reset. Control case: breakpoint 4 stops at PC 4 with one step, and continuing completes normally.

**Minimum correction:** distinguish an already-reported breakpoint stop from a fresh current-PC breakpoint. Preserve explicit single-step and resume behavior; test initial, reset, newly set, and loop-back breakpoints through the actual API.

## Evidence and review boundary

- **Q1 ordinary-dispatch issue resolved concurrently upstream:** initial inspection found SWITCH/YIELD preserving cleared IE, but the executable witness against the rebuilt tree observed IE enabled. Reinspection confirms `dispatch_ordinary` at `crates/platform/src/contexts.rs:384–390`, used by SWITCH and YIELD. It is not an open finding. The witness below checks the corrected paths without changing implementation files.
- The four §10.3 commands (`checks/verify_isa.py`, `transition_cases.py`, `alias_copy.py`, `numeric.mjs`) passed; these remain finite model/inventory evidence, not integrated conformance.
- `cargo test --workspace --locked`: passed, including real frontend compilation, CPU raw-word tests, translator division paths, Node differential tests, platform unit tests and native Machine tests. Passing tests did not cover the new witnesses above.
- `cargo build --workspace --locked`: passed.
- This document's `rustdoc --test` witness passed against the rebuilt libraries, reproducing M7 and the unsupported checked form while confirming the ordinary-dispatch fix. The final workspace test rerun also passed, including 21 native Machine tests after concurrent upstream additions.
- `node --test web/client.test.cjs`: six passing client tests. `node --test crates/lab/tests/oracle.mjs`: passed. `swift web/browser.test.swift`: passed at 1280px and 390px, **mocked API**, not live compiler integration.
- Live loopback server and `curl` exercised compile, Run, reset, breakpoint stop/resume, ISA/Wasm steps, Over/Out and independent verify. Over crossed a call and returned to PC 12 at depth 0; Wasm entered the same call at depth 1, then Out reached PC 12. At the PC-4 breakpoint in the constant fixture, verify matched Node; the following ISA step completed at step 2, so verification did not advance the paused execution. Browser automation was unavailable under this headless approval policy; no new live DOM interaction is claimed.
- Reviewed frontend sandbox/DWARF and validated-input translation boundaries; existing tests exercise host-file denial, cleared environment and real source locations. The compiler sandbox has CPU/wall/file limits but no hard RAM quota (`crates/frontend/src/sandbox.rs:150–157`). This is a disclosed resource limit, not a demonstrated sandbox escape.
- Live Rust source check: `run(6)` with `let x = n.wrapping_add(1);` on line 2 and `x.wrapping_mul(n)` on line 3 began at line 2/PC 0, Source stepped to line 3/PC 12 after three words, and Run returned 42 after six words.
- Decode-order review: `crates/cpu/src/lib.rs:204–219,263–298` validates word/features before record/input use, checks full record extent, and preserves record physical faults. `crates/cpu/src/memory.rs:96–116` rejects extended atomic variants before data/input use. `crates/platform/src/machine.rs:225–242,247–277` validates SYSTEM words before operand/side-effect handling. Existing D1/D2/precision tests passed; no additional decode-order defect established.

| Scenarios | Integrated evidence and remaining boundary |
|---|---|
| D1/D2 | Raw decode, reserved fields, feature and record faults exercised; production sealing is absent. |
| D3 | Native numeric and both DIV paths exercised; no FP or BULK base helper equivalence. |
| S1–S4 | Exact deficits, moves, calls/tails/root handling tested; not an exhaustive IRQ-at-each-move/record-failure campaign or production admission proof. |
| I1/I2 | Narrow globals, local bindings and table suffix publication tested; cross-instance re-exports and grower-loss/races are not integrated. |
| M1/M2/M8 | Native split-access priority, bulk endpoints/progress and selected physical diagnostics tested; no complete physical bus/page-walk/post-issue injection matrix. |
| M3–M6, G1/G2 | Standalone Ownership tests cover alias copy, revocation, holes and waits; native CPU wiring and multicore coherence remain absent. |
| M7 | Fixed after review; the native delayed-acceptance test preserves both instance associations. |
| C1–C8 | Context model tests cover authority/lifecycle/recovery; native service coverage is the limited slice above. |
| Q1/Q5/Q6 | Native IRQ/recovery, persistent episodes and captured source zero exercised; ordinary IE fix rechecked during this audit. |
| Q2/Q3/Q4 | WAIT always returns early (legal, no sleep proof); device rejection tested, uncertain posted writes not modeled; stale return uses serialized remote context transitions, not a second native CPU. |
| B1/B2 | Boot/launch model tests only; no integrated protected reset/admission/version-replacement system. |

## Executable regression witnesses (dispatch, M7 and FAULT.ACCEPT)

Run after `cargo build --workspace --locked`:

```sh
rustdoc --edition=2024 --test docs/c1-audit.md -L dependency=target/debug/deps \
  --extern c1_platform=target/debug/libc1_platform.rlib \
  --extern c1_cpu=target/debug/libc1_cpu.rlib \
  --extern c1_isa=target/debug/libc1_isa.rlib
```

The witness uses trusted host provisioning, then real native instructions for YIELD, the memory fault and event read. The SWITCH check directly exercises the same authoritative Contexts transition used by Machine.

```rust
use c1_cpu::Config;
use c1_isa::{Function, Image, Memory};
use c1_platform::{contexts::*, devices::Devices, machine::{Machine, Step}};
fn image(words: &[u32]) -> Image {
    let mut i = Image { words: words.to_vec(), ..Default::default() };
    i.functions.push(Function { peak: 8, ..Default::default() });
    i.exports.insert("run".into(), 0);
    i
}
// Q1: upstream fix enables IE on both successful ordinary routes.
let wcode = image(&[0xe0310000]);
let scode = image(&[0x01000000]);
let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
let d = c.provision_domain([
    Permission { power: Power::Schedule, scope: Scope::AllDomains },
    Permission { power: Power::InterruptEnable, scope: Scope::Core(0) },
]).unwrap();
let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
let w = m.provision(d, ContextSpec::worker(1,1,1,0), &wcode,
    "run", &[], Config::default()).unwrap();
let s = m.provision(d, ContextSpec::worker(2,2,2,0), &scode,
    "run", &[], Config::default()).unwrap();
m.contexts.provision_route(Route::Scheduler(w), s).unwrap();
m.contexts.bootstrap(0, w).unwrap();
assert!(matches!(m.step().unwrap(), Step::Transition(Transition::Transferred { to, .. }) if to == s));
assert_eq!(m.contexts.masks(0), Some((true, false)));
assert!(m.devices.ie());
m.contexts.exchange_ie(0, 0).unwrap();
assert!(matches!(m.contexts.switch(0, w), Transition::Transferred { .. }));
assert_eq!(m.contexts.masks(0), Some((true, false)));
// M7: a real linear bounds fault reaches recovery with an opaque instance identity.
let mut code = image(&[0x04010000, 0x40000000]);
code.memories.push(Memory { min: 1, ..Default::default() });
let recovery = image(&[0xe0320005, 0x04000000, 0xe0300050]);
let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
let d = c.provision_domain([]).unwrap();
let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
let w = m.provision(d, ContextSpec::worker(1,1,1,0), &code,
    "run", &[], Config::default()).unwrap();
let r = m.provision(d, ContextSpec::worker(2,2,2,0).with_role(Role::Recovery),
    &recovery, "run", &[], Config::default()).unwrap();
m.contexts.provision_route(Route::Fault(d), r).unwrap();
m.contexts.bootstrap(0, w).unwrap();
m.step().unwrap();
assert!(matches!(m.step().unwrap(), Step::Fault { fault, .. } if fault.pc == 4 && fault.cause == 0x20));
assert_eq!(m.contexts.current(0), Some(r));
m.step().unwrap();
let instance = m.cpu(r).unwrap().stack[0];
assert!(![0, w.raw(), r.raw()].contains(&instance));
assert_eq!(m.cpu(r).unwrap().stack, vec![instance, 0]);
// FAULT.ACCEPT with a null target is a normal refusal, not a trap.
m.step().unwrap();
assert!(matches!(m.step().unwrap(), Step::Instruction { context, pc: 8 } if context == r));
assert_eq!(m.cpu(r).unwrap().stack, vec![instance, 0, 1]);
```
