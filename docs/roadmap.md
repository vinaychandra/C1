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

Give the kernel scheduling powers. Try to inspect a suspended stack, substitute
a provider, redirect a return or reuse a revoked mapping. Check what the kernel
can learn from failure reports as well as from successful requests.

Then let the owner authorize an inspectable build. Changing the privacy contract
creates a distinct application identity. It does not unlock an existing session.

**Exit test:** the kernel cannot authorize its own replacement translator, and
the manufacturer cannot veto the owner’s choice. Document what the simulator
assumes about trust and what the platform actually enforces.

## 4. Run ordinary software

Work on the [translator gaps](../crates/translate/README.md#explicit-limits)
alongside First Boot. Prioritize resource imports, cross-domain service stubs,
atomic wait and notify, growth, passive segments, multi-instance calls and base
CPU fallbacks. Keep experimental SIMD separate from the Draft 2 profile.

**Exit test:** run unchanged programs of increasing complexity, from a parser
and compressor to a small database. Compare portable results, traps and memory
effects with an independent Wasm engine on both base and extended C1 targets.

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
