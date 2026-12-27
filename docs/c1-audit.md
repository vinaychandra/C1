# C1 audit: what a correct result can hide

A function can return the right answer even if the debugger skipped a breakpoint
or an interrupt resumed the wrong worker. These checks examine the machine at the
point where the error would first become visible.

The original audit found defects in fault reporting,
request handling and breakpoint stops. The cases below describe the corrected
behavior. For coverage of the full Draft 2 checklist, see [conformance](conformance.md).

## Which instance faulted?

Two instances can run the same code and fault at the same address. The instruction
address alone can't tell a recovery handler which memory to repair.

The original path lost the instance identity. Now a linear-memory fault records
an opaque identifier when the fault occurs. The [delayed acceptance test](../crates/platform/tests/machine.rs)
uses a third instance to read both reports. It must see distinct identifiers,
even when the code, memory index and offset match. A scheduler can't read them.

## Was the request refused, or was the instruction illegal?

`FAULT.ACCEPT` with a null worker used to raise an illegal-instruction fault.
The opcode is valid. The worker isn't. The CPU must consume the argument,
return `UNAVAILABLE` and advance to the next word.

The [request tests](../crates/platform/tests/request_boundaries/COVERAGE.md)
make this distinction for every proposed request. They also check the opposite
case: if the instruction fetch fails, the PC and operands must stay put.

## Did the worker stop before the instruction?

A breakpoint at the entry PC used to be skipped. The same mistake could occur
on return from an interrupt. In both cases the program might finish normally
without ever giving the user a chance to inspect its inputs.

The [HTTP tests](../crates/lab/tests/live.rs) set a breakpoint at PC 0 on a
function that returns `7`. The first Run stops with zero worker steps. The next
Run executes the instruction. A loop back to that PC must stop again.

## What remains outside the model

| Area | What the simulator establishes | What it doesn't establish |
| --- | --- | --- |
| [Admission](../crates/platform/src/admission/README.md) | A compatible but unauthorized provider is rejected. Replacing a provider preserves a live return. | Hardware sealing, package signatures or general import linking. |
| [Memory and devices](../crates/platform/src/machine/README.md) | Aliases share bytes. Revocation changes later access. An uncertain device write isn't issued twice. | Concurrent cache behavior, DMA completion or physical bus timing. |
| [Translation](../crates/translate/README.md#explicit-limits) | Supported Wasm operations lower to real C1 instructions. | Every Wasm proposal or a software fallback for every floating-point operation. |
| [Rust compiler](../crates/frontend/README.md) | The local sandbox restricts file access and execution time. | A hard RAM limit or safety as a public compiler service. |

## Reproduce the checks

```sh
cargo test --locked -p c1-platform --test machine --test request_boundaries
cargo test --locked -p c1-lab --test live
```

<details>
<summary>Run the original dispatch and fault cases as a standalone Rust test</summary>

The first case checks that `YIELD` and `SWITCH` re-enable interrupts. The second
faults at byte 65,536, reads the saved instance and tries to accept a null worker.
The host supplies the test images and routes. The test calls `Contexts::switch`
directly; the other operations run as native instructions.

```sh
cargo build --workspace --locked
rustdoc --edition=2024 --test docs/c1-audit.md -L dependency=target/debug/deps \
  --extern c1_platform=target/debug/libc1_platform.rlib \
  --extern c1_cpu=target/debug/libc1_cpu.rlib \
  --extern c1_isa=target/debug/libc1_isa.rlib
```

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

// Q1: both successful dispatch paths enable interrupts.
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

// M7: access the first byte beyond the end of a one-page memory.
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

</details>
