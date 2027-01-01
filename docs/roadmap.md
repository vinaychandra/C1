# C1 roadmap

C1 is a general-purpose processor design for translated WebAssembly. Its central
promise is that scheduling a program does not give the kernel permission to read
its code or memory. The device owner chooses which translators to trust.

The simulator exercises all [Draft 2 scenarios](conformance.md). That is a
starting point, not a frozen instruction set or proof of hardware isolation.
The [decision log](../DRAFT2.md) and [ISA candidate](../DRAFT2-ISA.md) remain
the design references. This roadmap describes what to build and what to test.

## 1. First Boot — run a small operating system

**Exit test passed on the single-core simulator.** Boot, launch, interrupt,
resume, terminate and reuse resources without giving the scheduler access to
application data.

Start with [two applications taking turns](../os/first-boot/README.md). Then
[replace a failed application](../os/first-boot/README.md#replace-a-failed-application).
B faults. A resumes. The OS retires B and releases its context. Supply new
Rust code for C. The OS creates C, rejects B’s old handle and schedules C on
the same core. C receives a fresh identity and a cleared, reused page.

The guest scheduler and interrupt handler execute translated C1 instructions.
The host sets up the board, supplies time and trusted compilation, and records
the trace. This test uses one reserved replacement slot, not a general loader
or a hardware reset. The next experiment is a real request and reply.

## 2. Make a service call across domains

**Exit test passed on the single-core simulator.** [Run the service call](../os/ipc/README.md).
A lends B a read-only request page and a write-only reply page. B publishes a
tagged product. A checks the tag, revokes both grants and repeats with new ones.
Changing B’s reply changes A’s return even with the debugger removed.

The guest rechecks after a premature wake, survives timer preemption and rejects
an old reply. Cancellation blocks a late store. A service trap ends in a bounded
timeout, not a second answer. The software handles one outstanding call without
a new instruction. This does not establish multicore ordering or prove a service
will compute honestly.

## 3. Test privacy and owner control

**Exit test passed in the hosted simulator.** [Compare the scheduler’s view with
the Lab’s](../README.md#test-app-privacy). The scheduler can resume an app, but
it cannot read its suspended stack, redirect its saved return or read a live
fault report. A substitute provider fails even with identical code. A withdrawn
page faults on the next read.

The kernel can deliver a build, not approve it. The owner can authorize a local
build even when the factory authority is unavailable. The new privacy contract
creates a distinct app, not a way into the old session. The host models the
[trusted owner path](../crates/platform/src/admission/README.md#who-controls-inspection);
these checks do not establish hardware isolation or rule out timing leaks.

## 4. Run ordinary software

**Exit test passed for the small workloads.** [Run and edit the apps](../examples/apps/README.md).
The parser, compressor and key/value store run together under the guest scheduler.
Node’s Wasm engine and both C1 profiles run the same compiled modules separately.
They agree on return values, trap causes and final memory, including a store made
just before a divide-by-zero trap.

The two-app example uses an explicit memory import to share one page. It tests
communication on C1, not portable Wasm equivalence. [Translator limits](../crates/translate/README.md#explicit-limits)
remain for general resource imports, service stubs, atomic wait and notify,
growth, passive segments, multi-instance calls and base CPU fallbacks.
Experimental SIMD remains separate from Draft 2.

## 5. Measure the cost

Measure code size, executed words, stack traffic and peaks, call overhead,
interrupt handling, context switches and service calls. Separate startup,
steady work and teardown. Compare the same workloads on a conventional target.

**Exit test:** reproduce the measurements from a fixed workload set. Use them
to decide which optimizations to prototype. Instruction counts alone do not
predict elapsed time.

## 6. Review and freeze the binary contract

Begin independent verification early. Review the candidate as one package:
encodings, stack effects, authority, boot, faults and interruption boundaries.
Use independent models for protected transitions; a Wasm engine cannot check
C1 interrupt or ownership semantics.

**Exit test:** satisfy [the freeze criteria](../DRAFT2-ISA.md#103-reproduction-and-remaining-gates),
reconcile any differences, and explicitly approve a versioned binary contract.
Keep unresolved implementation limits visible.

## 7. Build hardware

Use a cycle-aware model to guide a small single-core RTL implementation. Boot
the same software on an FPGA, then add cores and test shared-memory ordering,
coherence and isolation under real overlap.

**Exit test:** compare architectural traces from the prototype and simulator
on the same workloads, explain divergences and measure actual costs. A small
first implementation does not narrow C1’s general-purpose goal.
