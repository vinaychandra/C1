# WebAssembly CPU design log

**Design status** — The initial CPU architecture review concluded at 25aa. No first-core architecture decisions are currently pending. [Conformance testing and remaining work](#25ab--first-core-conformance-testing-deferred) are deferred. Section 15g and debugging questions from 23ac remain parked.

**Goal** — Design a processor that executes WebAssembly natively or nearly natively.

**Decided** — Standalone general-purpose CPU targeting a Wasm OS, starting with a microcontroller. Minimally translated Wasm ISA with fixed 32-bit instructions, an 8-bit primary opcode with grouped subopcodes, a 64-bit datapath and 64-bit addressing.

## What the specification gives us

The [W3C WebAssembly Core Specification](https://www.w3.org/TR/2026/CRD-wasm-core-2-20261008/) describes an abstract machine. The reference here does not commit us to a particular version or feature set.

| Area | Wasm defines | We decide |
| --- | --- | --- |
| Program format | Module sections, instruction encodings, validation rules | Who validates, what the CPU fetches, how code stays valid |
| Computation | Value types, operand stack effects, numeric results and traps | Hardware units, stack storage, timing, software assists |
| Control flow | Blocks, loops, label depths, branch arguments | How to locate targets and restore stack height |
| Calls | Signatures, locals, frames, returns, indirect call checks | Frame layout, return addresses, stack limits |
| State | Globals, tables, linear memories, bounds checks and growth semantics | Physical layout, allocation, protection and caching |
| Module lifecycle | Imports, exports, instantiation and start function behavior | Loader, linking, entry point and host services |
| System | Core Wasm leaves the surrounding platform to the embedding | Reset, I/O, interrupts, privileges, scheduling and debugging |

## 01 — Minimally translated, fixed-width Wasm ISA (decided)

Standard `.wasm` is the portable input. The CPU fetches fixed 32-bit instructions derived from Wasm (option C, with width settled in 16a). Preserve the typed operand stack and observable behavior of supported Wasm instructions. Translation decodes immediates and resolves structured branches where possible, including any required stack adjustments. It requires no optimizing compiler or register allocation.

Fixed instruction boundaries simplify fetch, decoding and pipelining. The trade-offs are a translation step and potentially higher code size and fetch bandwidth.

Section 16e defines the native opcode map and field layouts. The example below illustrates a translation using that encoding.

### Alternatives considered

All three options can accept a standard .wasm module as input. They differ in what is stored and fetched after loading.

- **A. Original bytes.** Decode Wasm instructions directly and resolve structured control flow during execution.
- **B. Original bytes plus metadata.** A loader validates the module and records information such as branch destinations and stack adjustments. Hardware fetches the original instructions and consults the metadata.
- **C. Predecoded instructions.** A loader rewrites function bodies into a CPU-specific format with explicit targets and decoded operands. The format can retain Wasm stack semantics.

Example: in a block containing a loop, a br 1 inside the loop exits the enclosing block. The immediate encodes a nesting depth. The CPU needs a way to find the address after the block and preserve any branch results.

### Encoding and branch trade-offs

Separate the **encoding** choice from **branch resolution**. Both original and translated code can use precomputed targets. A streaming decoder can consume [LEB128 immediates](https://webassembly.github.io/spec/core/binary/values.html) incrementally. A branch does not require buffering the intervening code. Without precomputed targets, forward branches can require scanning past nested constructs. The [branch rules](https://webassembly.github.io/spec/core/_download/WebAssembly.pdf#page=20) also require preserving branch arguments while unwinding the stack.

Consider a function with one i32 parameter and no results. Count only instruction bytes, including the final function end. The right column sketches one possible translation with 32-bit words and signed displacements from the current instruction (04w).

```text
Wasm bytes    Wasm                 Translated word
02 40         block
03 40           loop
20 00             local.get 0      0  LOCAL.GET 0
45                i32.eqz          1  I32.EQZ
0d 01             br_if 1          2  JNZ +6
20 00             local.get 0      3  LOCAL.GET 0
41 01             i32.const 1      4  I32.CONST 1
6b                i32.sub          5  I32.SUB
21 00             local.set 0      6  LOCAL.SET 0
0c 00             br 0             7  JMP -7
0b              end
0b            end
0b            end                  8  RETURN 0
```

- Original code occupies 21 bytes. Two 32-bit targets would add 8 bytes before any lookup indexing or alignment. Actual metadata layout remains open.
- Translated code occupies 36 bytes. Neither branch needs stack cleanup here. The repeated path fetches 14 original instruction bytes or 32 translated bytes per iteration before caching and metadata reads.
- The 8-bit primary opcode selects how to interpret the remaining 24 bits (16b). Extended forms use that field to locate a protected PC-relative operand record (16c).
- A loader could translate at install time or on a development machine. Unprivileged code must come from the trusted validating translator (see 04f.1).
- Before freezing a format, compare total installed size, dynamic instruction fetch bytes, metadata accesses and decoder complexity on representative programs. This loop illustrates the trade-off, not an average.

## 02 — General-purpose architecture, microcontroller first (decided)

**Long-term goal** — A standalone CPU capable of running an operating system written in Wasm. The kernel itself should execute on this CPU using the Wasm-derived ISA.

**First implementation** — A standalone microcontroller that boots translated firmware, controls peripherals and handles interrupts. It should run without a host CPU or an OS.

As we design the first implementation, check how a future kernel could save and restore execution state, isolate programs and control devices. See 08a for the initial authority model.

## 03 — Initial Wasm feature set (decided)

This table summarizes the agreed feature scope. It is not an opcode-level conformance checklist. Day-one support includes operations implemented by translation, firmware or the runtime.

| Area | First implementation | Later or deferred |
| --- | --- | --- |
| Scalar arithmetic | Native i32 and i64. All f32 and f64 operations, with software emulation via a recoverable CPU trap | Full hardware FPU |
| Control flow | Structured branches resolved during translation where possible, multi-value blocks and returns, direct and checked indirect calls, dedicated tail calls | Wasm exception handling |
| Linear memory | 32-bit and 64-bit addressing, variable memory count, protected descriptor table, hardware MEMORY.SIZE, runtime memory.grow and at least two transparent descriptor registers | Larger descriptor banks and selective invalidation |
| Bulk memory | Copy, fill, initialization and segment drop via software | Multi-cycle copy and fill hardware, reuse for initialization where practical |
| References and tables | funcref, externref, Table32 and Table64 with hardware get/set/size and software bulk operations and growth, explicit runtime resource management | Typed function references, managed objects and Wasm GC |
| Stack | Untagged values | Translator-generated stack maps when needed |
| Concurrency | Single core, shared memory and atomics, runtime-assisted wait and notify | Multicore |
| Vectors | Scalar operations only | v128, SIMD and Relaxed SIMD |

### 03a — Full 64-bit support (decided)

Prefer Wasm64 as the general-purpose compilation target. Retain Wasm32 compatibility within the supported feature set.

Choose option C for the first implementation. Use a 64-bit integer datapath with native i32 and i64 arithmetic and a 64-bit architectural address width. Support both 32-bit Wasm linear memory indices and 64-bit indices (Memory64). Preserve the address type declared by each memory and the operation width specified by each instruction.

The goal is a 64-bit platform from the outset, including for the eventual Wasm OS. Physical RAM capacity and implemented physical address bits are independent of the instruction width in 16a and the stack layout in section 04.

### 03b — Full scalar floating point, implemented progressively (decided)

Include all scalar f32 and f64 operations in the derived ISA from the outset. The target is full hardware support (option C). The first core may emulate every FP and FP.SAT operation (18a). Keep translated binaries compatible as hardware coverage grows.

1. Provide software emulation for operations missing in hardware.
2. Add hardware for common operations such as addition, subtraction, multiplication and comparisons.
3. Complete the FPU, including division, square root and remaining conversions.

**Unimplemented-instruction trap** — A recognized instruction missing a hardware implementation raises a recoverable CPU trap before consuming operands or committing results. Firmware can emulate it and resume at the next instruction on success. If the operation itself requires a Wasm trap, such as an invalid trapping float-to-integer conversion, the handler must deliver that outcome instead. Unknown encodings remain distinct from recognized, emulatable operations.

The handler receives the raw instruction in INFO_0 (08r) and locates the saved operand state through INTERRUPTED_CCP (08m).

### 03c — Full multi-value support from the first implementation (decided)

Choose option C. Support variable numbers of function parameters and results, block parameters and results, and the corresponding branch arguments. Impose no small fixed architectural limit on result count. Validation and available resources still apply.

Returns and taken branches must preserve the required values in order while discarding intervening stack entries. Branches to loops carry loop parameters. Branches out of blocks or if constructs carry their results.

See 04s for returns and 04t for branch unwinding. The translator splits large stack operations into bounded native instructions (20c.2). The bound applies to work per instruction, not Wasm arity.

### 03d — Multi-cycle bulk memory instructions, implemented progressively (decided)

Choose option B. Support memory.copy, memory.fill, memory.init and data.drop from the outset. Start with software emulation via the unimplemented-instruction trap. Then add a CPU state machine using the existing memory interface for copy and fill. Reuse the copy path for memory.init where practical. Keep data.drop as a runtime update to segment state. See 24h for hardware acceleration reporting.

Check complete logical source and destination ranges as applicable before writing, without letting address arithmetic wrap. Out-of-bounds operations trap without partial writes. Preserve overlapping copies as memmove would. Execution must appear synchronous to the issuing program. Physical validation and resumption follow 13o–13p.

Interrupt opportunities follow 13t. The decision to add a dedicated DMA controller remains deferred to peripheral design.

### 03e — Basic references and tables from the first implementation (decided)

Choose option B. Support both funcref and externref from the outset. Include ref.null, ref.is_null, ref.func, checked call_indirect, table.get/set/size/grow/fill/copy/init and elem.drop. Indirect calls check bounds, null entries and signature compatibility.

Keep references opaque to Wasm code. Function references enable callbacks and dynamic dispatch. External references let the runtime expose objects without revealing their representation.

See 03l for lifetime management. See 04n for representation. Specific OS resource APIs remain open. Typed function references and GC reference types remain outside the initial scope.

### 03f — Dedicated tail-call instructions from day one (decided)

Choose option C. Provide dedicated tail-call instructions for Wasm return_call and return_call_indirect. The indirect path retains the bounds, null and signature checks of call_indirect before `TAIL_CALL STACK` or the expanded sequence starting with `TAIL_CHECK STACK` (04m–04o, 20m).

Preserve the callee's arguments and the original caller's return destination while replacing the current frame. A chain of tail calls must not accumulate frames, even when successive functions need different amounts of local storage. The final callee returns its results directly to the original caller.

The native encodings are assigned in 16e. Whether to share a multi-cycle implementation with calls and returns remains open.

### 03g — Variable number of linear memories from day one (decided)

Choose option C. Support a variable number of linear memories per module, subject to available resources. Keep descriptors in a protected, memory-resident table. The transparent register bank in 05i accelerates lookup without limiting the number of memories.

Use the selected memory's address type and bounds for each access. For memory.copy, resolve and check the source and destination independently. Preserve overlap semantics even if two indices refer to the same memory.

See 05c–05f for descriptor layout and addressing. See 05h for permissions and 05i for caching.

### 03h — Defer SIMD entirely (decided)

The initial ISA excludes v128, standard SIMD and Relaxed SIMD. Reject modules requiring these features during translation. There is no initial vector storage, software emulation or hardware execution requirement. Revisit SIMD as a future ISA extension when designing support for wider values.

### 03i — Shared memory and atomics on one core (decided)

Choose option B. Support shared linear memory and Wasm atomic operations from day one. Start with one physical core and defer multicore implementation.

Support atomic loads, stores, read-modify-write operations (including compare-and-exchange) and fences. All RAM backing linear memory supports every atomic access width (19a). Delegate wait and notify to the runtime or OS, including MMIO rejection under 13ac. Preserve atomicity across interrupts and accesses by any other participating memory masters. Interrupt masking alone cannot exclude another bus master.

**Deferred** — Thread creation, scheduling, memory bus arbitration and future multicore coordination. See section 09 for context-switch instructions.

### 03j — Defer Wasm language-level exceptions (decided)

Choose option A. The first implementation does not support Wasm exception tags, try_table, throw, throw_ref or exnref. This leaves CPU traps, including the recoverable unimplemented-instruction trap, and hardware interrupts in scope.

**Stack design follow-up** — Check that a future software unwinder could walk caller frames, identify the relevant call site, restore the operand stack and transfer control to a matching handler with its payload. See 04h for ordinary frames. Handler metadata remains open.

### 03k — Untagged hardware stack and future stack maps (decided)

Choose option C. Keep the hardware stack free of per-value type tags. Defer Wasm GC, including managed structs and arrays. Implement translator-generated stack maps when precise reference tracking is needed.

When designing frames, preserve a way to associate suspended execution points with their maps. Maps must account for references in locals, operand slots and any saved or cached values at supported safepoints. The map format and safepoint policy remain open.

### 03l — Explicit resource management (decided)

Choose option A. The runtime, and eventually the OS, owns resource lifetimes. Applications explicitly release resources through the relevant API. The CPU treats externref as opaque and performs no reference counting.

Closing a resource invalidates access through every copy of its handle. Existing references remain safe to copy or pass. Reusing a resource table entry must never give a stale handle access to a new resource. The runtime chooses the handle representation and stale-handle checks subject to 04n.

## 04 — Architectural state and CPU registers (in progress)

### 04a — Pure stack machine with transparent hardware caching (decided)

Choose option A. The ISA exposes no general-purpose registers or dedicated top-of-stack operand registers. Operands live on a memory-backed stack. Hardware manages any cached entries, including spills and fills. Cache depth can vary across implementations without changing binaries or the OS context format. Special-purpose execution and system registers remain in scope.

Before exporting a thread context, the CPU must make all live operands, locals and call frames available in the saved stacks (20a). For example, suspending after two local.get instructions and resuming at i64.add must preserve both inputs. A short interrupt that returns to the same thread need not flush the cache if it preserves the interrupted state.

### 04b — Separate operand and call stacks (decided)

Choose option B. Each execution context has two CPU-managed stacks with independent pointers and protection bounds. The operand stack holds values. The call stack holds return addresses and saved caller state. Operand operations cannot access control frames. Check each stack against its own bounds to prevent overflow and underflow.

SP and CSP are working names for the two pointers. See 04d for growth and bounds conventions. See 04g for bounds registers. See 04h for ordinary frames. Both stacks use physical addresses (22a) and require resident RAM (20c.1). Any compiler-managed stack in Wasm linear memory is separate from these CPU stacks.

### 04c — In-place parameters and locals (decided)

Choose option A. On an ordinary call, reuse the caller's argument slots as the callee's parameter locals without copying. FP marks the start of this area. The callee initializes additional locals in index order using LOCALS.ZERO before executing its Wasm body (20k). Temporary operands follow the locals. An ordinary pop must never consume a local or a caller value.

On return, place the results in order starting at the callee's frame base, discard the rest of its operand frame and restore the caller's FP from the call stack. Tail calls may need to move arguments when replacing a frame.

**Deferred** — A dedicated local cache may be added transparently. It must stay coherent with the operand cache and backing storage as slots change roles.

### 04d — Upward-growing, byte-addressed stacks (decided)

Both stacks grow toward higher byte addresses. SP and CSP point to the next free byte on the operand and call stacks respectively. Each stack has an inclusive base and an exclusive limit. For either stack, let P be its pointer.

The following conditions must hold before each operation. Translation and entry checks can establish them in advance (04f.2).

- Storage occupies [base, limit). Live bytes occupy [base, P).
- An empty stack has P == base. At P == limit the stack is full and P must not be dereferenced.
- Before pushing N bytes, check N <= limit - P. Write at P and advance P by N.
- Before popping N bytes, check N <= P - floor. Read at P - N and retreat P by N. For ordinary operand pops, floor is the end of the current frame's locals. For whole call frames, floor is the call stack base.
- Maintain base <= floor <= P <= limit. Check before modifying state. A failed bounds check leaves the stack unchanged.

With no parameters or locals, FP equals the incoming SP and the temporary operand area starts empty. See 04e for operand slot size. See 04h for call frame size.

### 04e — Uniform 64-bit operand and local slots (decided)

Every scalar parameter, local and temporary occupies one 8-byte aligned slot. SP and FP are byte addresses aligned to 8 bytes. Local i resides at FP + 8 × i. A single-value push or pop moves SP by 8 bytes. This choice leaves instruction width, linear memory access widths and control frame size independent.

- i32 and f32 values occupy bits 31–0. Bits 63–32 must be zero whenever a 32-bit value is produced or stored in a slot, including cached values and emulation results.
- i32 -1 is 0x00000000FFFFFFFF. Signed operations interpret bit 31 as the sign bit. Explicit signed widening produces 0xFFFFFFFFFFFFFFFF.
- Preserve f32 bits exactly when placing them in a slot. Padding does not convert the value to f64.
- i64 and f64 use all 64 bits. Each funcref and externref occupies one opaque slot. Slots have no hardware type tags.

### 04f.1 — Validated Wasm through a trusted translator (decided)

Choose option A. Validated Wasm is the only entry point for unprivileged code. The trusted translator validates the module, preserves its semantics and emits fixed 32-bit instructions and execution metadata. Arbitrary derived-ISA binaries cannot be submitted directly for unprivileged execution.

The platform must protect the generated code and metadata, including PC-relative operand records (16c), against unauthorized modification (22b) and preserve valid control flow across calls, traps and context restoration. Publish generated code and its records under 22d. Cached translations must remain traceable to trusted output. See 08a for system instruction authority. Boot policy remains open.

Static guarantees include operand types, sufficient operands at each reachable operation and valid local indices. Dynamic conditions such as available physical stack space, linear memory bounds and indirect call targets still require runtime enforcement.

### 04f.2 — Verified stack effects and entry capacity checks (decided)

No architectural OB register. The trusted translator validates operand usage and local indices, preserves the boundary between locals and temporaries, and emits the maximum temporary depth for each translated function, including any translator-introduced slots. For STACK.MOVE it also verifies both ranges and the safe reuse of slots under 20f. Ordinary operand operations require no additional per-instruction bounds checks. Debug implementations may add them.

Hardware checks capacity on every function entry before changing either stack. For a valid destination frame base within the operand stack bounds, require:

    parameter_count + additional_local_count + max_temporary_slots
        <= (operand_limit - destination_frame_base) / 8

Use overflow-safe arithmetic. For ordinary calls the destination starts at the first argument, so parameters are counted once. For a tail call check the replacement frame at its destination before moving arguments. Independently require enough call stack space whenever allocating a control frame. On failure, trap with both stacks unchanged.

### 04g — Four dedicated stack protection registers (decided)

Choose option A. Each execution context has four 64-bit architectural bounds registers. Only privileged software may read or write them directly.

| Stack | Inclusive base | Exclusive limit | Required ordering |
| --- | --- | --- | --- |
| Operand | SB | SL | SB ≤ FP ≤ SP ≤ SL |
| Call | CSB | CSL | CSB ≤ CSP ≤ CSL |

Privileged software uses BOUNDS.GET and BOUNDS.SET to read or write a single bound (16e). BOUNDS.SET checks 8-byte alignment and the applicable ordering above before consuming the new bound or updating the register. A failed check raises INVALID_STACK_BOUNDS (08x.1). Context restoration can set multiple bounds together. Trusted setup authorizes the ranges. Ordinary calls, returns and tail calls within a stack pair leave the bounds unchanged. Hardware uses them for the capacity checks in 04f.2.

### 04h — Compact ordinary call frames (decided)

Choose option A. Each ordinary call pushes a fixed 24-byte record on the protected call stack. Require CSL − CSP ≥ 24 before committing the call. Advance CSP by 24 on call and retreat it by 24 on return. Offsets are relative to CSP before the push. After the push, the record begins at CSP − 24.

| Byte offset | 64-bit field |
| --- | --- |
| 0 | Return PC |
| 8 | Caller FP |
| 16 | Caller MCP |

The saved return PC is the address of the CALL instruction plus 4 bytes (16a). The return instruction supplies the result count R (04s, 20h).

Before reading the caller record or moving results, every return requires CSP − CSB ≥ 24. A failed check raises INVALID_STACK_BOUNDS (08x.2).

The callee FP is the destination for results. Before restoring caller FP, move the top R values in order to that destination with overlap-safe semantics. Resume with SP = callee FP + 8 × R. Tail calls must keep that destination, preserve the result contract and reuse the existing control record. This avoids saving SP.

Trusted translation ensures a caller record exists for tail calls. TAIL_CALL, TAIL_CHECK and TAIL_CALL.PLACED leave CSP unchanged and skip the record-presence check (25aa). The replacement frame still requires the operand stack capacity check in 04f.2.

Calls, tail calls and returns commit their frame changes before any destination fetch fault is delivered (21a).

Trap frames, controlled kernel entry and entry from firmware are separate questions.

### 04i — Single architectural Module Context Pointer (decided)

Choose option B. The 64-bit MCP identifies the active module instance, allowing instances to share translated code while accessing distinct bindings. There is no architectural FCP. Function identity can be recovered from PC and protected code metadata when needed.

Ordinary calls save caller MCP at offset 16. Same-instance calls keep MCP unchanged. Cross-instance calls install the target function's owning MCP, including for indirect calls. Returns restore the saved MCP. Tail calls select the new target's MCP without changing the original caller's saved MCP. Preserve active MCP across thread suspension.

The nine core execution registers are PC, SP, FP, CSP, MCP, SB, SL, CSB and CSL (72 bytes). See section 08 for system registers and the execution context layout.

### 04j — Fixed module context header (decided)

Choose option A. MCP points to a protected, fixed-size header with the same field offsets across all module instances. Resource tables are allocated independently and can vary in size. The loader establishes the bindings. Unprivileged Wasm code cannot directly modify the header.

Read header fields from memory initially. Transparent hardware caching may be added later without changing the layout or exposing new architectural registers.

### 04k — 64-byte module context header (decided)

Choose option A. MCP points to a 64-byte header aligned to 64 bytes. Each field occupies eight bytes. Offsets are in bytes relative to MCP. The size excludes the resource tables.

| Offset | Field | Contents |
| --- | --- | --- |
| 0x00 | GLOBALS | Pointer to a unified array of 64-bit global slots in Wasm index order (07a–07b) |
| 0x08 | MEMORIES | Pointer to an array of tagged 64-bit memory descriptor pointers |
| 0x10 | FUNCTIONS | Function binding table pointer |
| 0x18 | TABLES | Pointer to an array of 64-bit table descriptor pointers |
| 0x20 | METADATA | Shared immutable module metadata pointer |
| 0x28 | DATA | Per-instance data segment state pointer |
| 0x30 | ELEMENTS | Per-instance element segment state pointer |
| 0x38 | RESERVED | Zero |

Use zero for absent resource categories. Keep the header outside ordinary Wasm linear memory. Only trusted platform software may establish or modify bindings. Wasm instructions can still mutate authorized resource contents. Keep shareable definitions and payloads in module metadata and track segment drops per instance.

### 04l — Separate bindings and descriptors with direct local calls (decided)

Choose A + C. A protected 16-byte binding pairs a function with its owning module instance. Immutable 32-byte function descriptors can be shared across instances.

| Binding offset | Field | Bytes |
| --- | --- | --- |
| 0x00 | Function descriptor pointer | 8 |
| 0x08 | Target MCP | 8 |

| Descriptor offset | Field | Bytes |
| --- | --- | --- |
| 0x00 | Entry PC, including the local initialization sequence when present (20k) | 8 |
| 0x08 | Reserved for runtime-defined metadata, opaque to the CPU | 8 |
| 0x10 | Parameter count | 4 |
| 0x14 | Additional local count, including translator temporaries and excluding parameters | 4 |
| 0x18 | Result count | 4 |
| 0x1C | Maximum temporary operand depth in slots | 4 |

- The trusted translator resolves direct local calls and tail calls to the target descriptor. They bypass the binding table and retain MCP. See 04q for descriptor indexing.
- Direct calls to imports use the instance's FUNCTIONS table to resolve the target descriptor and MCP published in 22h. Local functions exposed through exports or references still need an instance-aware representation.
- Indirect calls resolve through the selected Wasm table and check bounds, null and signature compatibility before entry. All paths retain the capacity checks in 04f.2 and frame rules in 04h.

### 04m — Software-managed signatures (decided)

Keep the immutable 32-byte descriptor. The eight bytes at offset 0x08 are reserved for runtime-defined metadata. The ISA assigns them no signature format or meaning. The CPU does not interpret them.

The trusted translator checks direct local calls. The loader checks imports when binding them. For indirect calls and indirect tail calls, translated code or a trusted runtime helper checks signature compatibility before control transfer. If the target is provably compatible, the translator may omit the comparison. A mismatch must trap. Use the same resolved binding for the check and the call, even if the table entry changes. Bounds and null checks still apply. Hardware handles frame management and capacity checks without dedicated signature logic.

### 04n — Opaque references with all-zero null (decided)

Both funcref and externref occupy one untagged 64-bit slot. For both types, zero is null and every valid non-null representation is nonzero. The runtime owns the encoding, resolution and lifetime of non-null references. The ISA assumes no pointer format or stable binding address. The translator preserves the distinction between references and integers.

All currently supported additional locals can be initialized by zero-filling their slots. Null tests can use a 64-bit zero comparison. An indirect call must resolve its funcref to the checked target described in 04l–04m.

### 04o — Two-slot resolved call targets (decided)

Choose option B. Trusted code places the resolved descriptor pointer at SP − 16 and the target MCP at SP − 8, immediately above the arguments. SP points to the next free byte. Include both temporary slots in the translated peak depth. Preserve the exact checked pair and keep its targets valid across interrupts until entry. No architectural target registers are needed.

- `CALL STACK` with P parameters uses new FP = SP − 16 − 8 × P. On successful entry, consume the pair, reuse the arguments in place, push the 24-byte control frame and install the target MCP.
- `TAIL_CALL STACK` reads arguments from the same source but reuses the current FP and control frame. Capture the pair before relocating arguments with overlap-safe semantics. For expanded tail calls, leave the pair in its original slots through TAIL_CHECK and every STACK.MOVE. Only TAIL_CALL.PLACED consumes it (20m).
- Perform capacity checks before consuming either slot or modifying either stack. On success the temporary pair is outside the callee's visible arguments and locals.

### 04p — LOCAL and STACK call addressing modes (decided)

CALL, TAIL_CALL, TAIL_CHECK and TAIL_CALL.PLACED each support exactly two target modes. Both supply a function descriptor and target MCP to the same entry logic.

- **LOCAL** — The translator identifies the local descriptor. Use the current MCP and bypass the binding table. No target slots are pushed. For an ordinary call with P parameters, new FP = SP − 8 × P.
- **STACK** — Use the resolved pair specified in 04o. TAIL_CHECK leaves it intact. The transfer consumes it. Indirect calls use this mode after software checks.

For an imported call, emit `BINDING.GET i` followed by `CALL STACK`, `TAIL_CALL STACK` or the expanded STACK sequence in 20m. BINDING.GET reads the 16-byte binding at FUNCTIONS + 16 × i, where FUNCTIONS is the table pointer at MCP + 0x10. Push the descriptor pointer first and the target MCP second. Account for both slots in translated peak depth. The loader checks the import signature at binding time. There is no IMPORT addressing mode. See 08b for system imports.

### 04q — Indexed local descriptors in shared metadata (decided)

Choose option B. For all LOCAL call, tail-call and capacity-check forms, the translator supplies a zero-based local descriptor index. The immutable 32-byte descriptors form a contiguous array at byte offset 0x40 from the shared metadata base (04r).

    metadata_base = read64(MCP + 0x20)
    descriptor_address = metadata_base + 0x40 + (i << 5)

The array is inline, so there is no descriptor-base pointer to dereference. The instance header field at MCP + 0x38 stays reserved and zero. A local descriptor index may come from the instruction word or an extended operand record (16c).

### 04r — Shared metadata header layout (decided)

The shared, immutable metadata block begins with a 64-byte header aligned to 64 bytes. Each translated module shares this header across its instances. The separate per-instance context header in 04k is unchanged.

| Byte offsets from metadata_base | Size | Purpose |
| --- | --- | --- |
| 0x00–0x1F | 32 bytes | Reserved for CPU-defined fields |
| 0x20–0x3F | 32 bytes | Runtime-defined fields, opaque to hardware |
| 0x40 onward | 32 bytes each | Inline local function descriptors |

### 04s — RETURN and RETURN.PLACED (decided)

For explicit and implicit returns, retain the function descriptor result count at offset 0x18. The return instruction supplies the same count without a descriptor lookup. As revised by 20d and 20h, `RETURN n` moves the top n slots from SP − 8 × n to the callee FP in order with overlap-safe semantics. It accepts 0–32 results. For n = 0, no values move.

`RETURN.PLACED n` requires the n results already in order starting at the callee FP. It moves no slots and supports the full unsigned 32-bit result count. Both instructions set SP to callee FP + 8 × n and restore PC, FP and MCP from the 24-byte control frame (04h). Use the inline or extended placed form in 20i.

### 04t — Separate UNWIND instruction for branches (decided)

Choose option A. UNWIND d,p preserves the top p operand slots in order and discards the d slots immediately beneath them. It changes neither the call stack nor the branch destination. With the incoming SP, move p slots from SP − 8 × p to SP − 8 × (p + d) using overlap-safe semantics, then subtract 8 × d from SP. For p = 0 only SP changes. Omit the instruction when d = 0.

The trusted translator computes both counts per branch target. `UNWIND d,p` has two unsigned 12-bit counts. Use `UNWIND.X` with two unsigned 32-bit counts in one PC-relative record when either count exceeds the inline field (16d). Moving more than 32 preserved slots requires a translated sequence regardless of encoding. Discarding slots by adjusting SP does not count as movement (20d–20h).

For an unconditional branch needing cleanup, emit the cleanup sequence (including any STACK.MOVE instructions) followed by JMP or JMP.X. For br_if, consume the condition on both paths and bypass cleanup and the jump on the untaken path. A branch within inline reach and without cleanup can use a single conditional instruction. Use the conditional expansion in 16d for farther targets.

### 04u — Translate br_table to ordinary branches (decided)

Choose A only for the initial ISA. Support Wasm br_table through translator-generated comparisons and ordinary branches. The translator can use a linear chain or a balanced decision tree. Evaluate the unsigned i32 selector once, route out-of-range indices to the default target and remove the selector on every path before target-specific UNWIND operations. Account for temporary locals and peak operand depth separately as described in 04v.

**Deferred** — B1 would add JMP_TABLE with protected targets and translator-generated cleanup sequences. Allocate no opcode or metadata field for it now. Keep comparison-based translation available for CPUs without the extension. Existing translated code continues to work on future compatible CPUs.

### 04v — Translator-generated temporary locals (decided)

Choose A. Use private locals when translation needs to preserve a value for later reuse. For br_table, save the selector once with LOCAL.SET and reload it with LOCAL.GET for comparisons. The translated code must preserve the Wasm-visible stack on every outgoing path. The translator may reuse a slot when temporary lifetimes do not overlap.

Count private slots in the descriptor's additional local count (0x14). Include any operands used by the emitted sequence in maximum temporary operand depth (0x1C). Do not count the local slots again as temporary operands. No new stack manipulation instructions are required initially. Defer PICK n.

### 04w — Current-PC-relative direct branches (decided)

Choose C1 for JMP, JZ and JNZ with signed 24-bit inline displacements. JMP.X reads a signed 64-bit displacement from a PC-relative record (16d). PC is a 64-bit byte address, and d counts 4-byte instructions from the branch itself (16a).

    taken_target = current_PC + sign_extend(d) × 4
    fallthrough  = current_PC + 4

JMP and JMP.X always take the branch. JZ and JNZ consume the condition on both paths. The translator resolves and validates targets. Displacement 0 targets the branch itself and +1 targets the next instruction. Compute branch targets without wrapping. A fetch fault at the selected next PC preserves the completed branch state (21a).

### 04x — Full-width conditional branches without arithmetic flags (decided)

JZ and JNZ consume one 64-bit slot on both paths. JZ branches if all 64 bits are zero. JNZ branches if any bit is set. There are no architectural arithmetic condition flags. Comparisons produce explicit values on the operand stack.

Wasm32 and Wasm64 both use i32 conditions for br_if. The zeroed upper bits required by 04e preserve this behavior. The trusted translator may fold an immediately consumed i64.eqz into an inverted native branch without truncating the input.

### 04y — Table32 and Table64 with shared execution machinery (decided)

Choose B + C. Support both index widths from day one. Each table declares its address type independently of linear memories. Share 64-bit execution machinery wherever possible. The translator validates index types. Both tables store opaque 64-bit references. The br_table selector remains i32.

Preserve width-specific results, limits and failure values. For example, a failed table.grow produces 0x00000000FFFFFFFF for Table32 and 0xFFFFFFFFFFFFFFFF for Table64. Check bounds and prevent overflow when converting element indices to byte addresses.

### 04z — Hardware table access with a shared load/store unit (decided)

Choose B + C. Implement TABLE.GET, TABLE.SET and TABLE.SIZE in hardware from day one. Reuse the load/store unit for descriptor lookup, address generation, bounds checks and memory transfers. Keep table storage separate from Wasm linear memory. References are opaque 64-bit values.

GET and SET check the unsigned element index against the current count before committing any changes. Both use overflow-safe addressing as specified in 04y. SIZE returns the current element count in the declared index width. Software handles table.grow under 22g. It also handles table.fill, table.copy, table.init, elem.drop, reference resolution and signature validation.

## 05 — Resource descriptors (in progress)

### 05a — Shared table descriptors through pointer arrays (decided)

Choose option B. Each module instance's TABLES field points to a protected array of 64-bit pointers. Each entry identifies the protected descriptor for one Wasm table. The trusted loader resolves imports so that every binding of the same table points to the same descriptor, even at different module-local indices.

    tables = read64(MCP + 0x18)
    descriptor = read64(tables + 8 × table_index)

When growth changes the backing address or element count, the runtime updates the shared descriptor under 22g. All instances must observe a consistent address and count.

### 05b — Table descriptor prefix and runtime extensions (decided)

Choose option C. Each protected table descriptor starts at a 16-byte-aligned address. Hardware interprets only the first 16 bytes.

| Offset | Field | Width | Meaning |
| --- | --- | --- | --- |
| 0x00 | BASE | 64 bits | Byte address of 8-byte-aligned backing storage |
| 0x08 | SIZE | 64 bits | Current element count |

Each element is an 8-byte opaque reference. After checking index < SIZE, compute BASE + 8 × index with overflow-safe arithmetic. TABLE.SIZE returns SIZE. The runtime may append fields starting at 0x10, including maximum size, element type, ownership and allocation details. Allocation size may vary. Alignment alone does not guarantee a consistent two-field update. See 05a.

### 05c — Linear memory descriptor lookup (decided)

Choose B. Each module instance has a protected array of 8-byte pointers to independently allocated, protected linear memory descriptors. As with tables, all bindings to the same memory point to one authoritative descriptor, even when module-local indices differ.

    memories = read64(MCP + 0x08)
    binding = read64(memories + 8 × memory_index)
    descriptor = binding & 0xFFFFFFFFFFFFFFF0

Growth must preserve a consistent mapping and size for all users (05g.2). See 05i for directly indexed descriptor registers. See 05h for per-binding permissions.

### 05d — Per-memory contiguous or paged backing (decided)

Choose D. Each protected linear memory descriptor selects contiguous or paged backing independently. Both modes present the same linear byte offsets and Wasm bounds to applications. The mode belongs to the memory, so every instance sharing its descriptor uses the same mapping.

Implement contiguous physical backing first. Add per-memory paging later, allowing both modes on one CPU. A contiguous-only CPU must reject an unsupported paged descriptor before access. Discover paging support through ISA_FEATURES bit 0 (24g). Memory32 and Memory64 are independent of the backing mode.

Section 06 defines linear memory page tables and translation caching. The first core uses physical addresses for code, CPU stacks and protected execution metadata under 22a.

### 05e — Compact linear memory descriptor (decided)

As revised by 06d, each protected descriptor begins with a 16-byte architectural prefix aligned to 16 bytes. Runtime-defined extensions may follow at offset 0x10. Bit numbering starts at the least significant bit of each 64-bit word.

| Byte offset | Bits | Field | Meaning |
| --- | --- | --- | --- |
| 0x00 | 0 | PAGED | 0 for contiguous, 1 for paged |
| 0x00 | 1–2 | ROOT_LEVEL | L0–L3 encoded as 0–3, zero for contiguous mode |
| 0x00 | 3–15 | Reserved | 13 bits |
| 0x00 | 16–63 | FRAME | Physical frame number of the contiguous base or root table |
| 0x08 | 0–48 | PAGE_COUNT | Current size in 64 KiB Wasm pages |
| 0x08 | 49–63 | Reserved | 15 bits |

Word 0 holds translation configuration. Word 1 holds logical size. Decode the aligned byte address as word0 & 0xFFFFFFFFFFFF0000 and PAGE_COUNT as word1 & 0x0001FFFFFFFFFFFF.

The 49-bit field includes the maximum Memory64 count of 2^48 pages. A valid count must respect the memory's declared address width, limits and implementation capacity. Never truncate a full-range byte count to 64 bits.

### 05f.1 — Last-byte page-index bounds checking (decided)

Choose B. Use the shared 64-bit address generation unit for Memory32 and Memory64, with the same logical check for contiguous and paged backing. For a nonempty access of width W bytes:

    effective = checked_add_u64(unsigned_address, immediate_offset)
    last_byte = checked_add_u64(effective, W - 1)
    if (last_byte >> 16) >= PAGE_COUNT: trap MEMORY_OUT_OF_BOUNDS

Use the same checked calculation for static offsets from the instruction word and from extended operand records (16c). Both additions trap on unsigned overflow. Check the entire range before committing any writes. The 16-bit shift reflects the 64 KiB Wasm growth unit, independent of hardware page size. Zero-length bulk operations require a separate endpoint check. Atomic alignment is an additional constraint.

### 05f.2 — 64 KiB-aligned contiguous linear memory (decided)

Choose C. In contiguous mode FRAME is the 64 KiB-aligned physical base shifted right by 16. The trusted runtime must ensure the entire backing range fits in authorized physical memory without wrapping. For a validated effective offset:

    physical_page = FRAME + (effective >> 16)
    physical_address = (physical_page << 16) | (effective & 0xFFFF)

Bounds checking and address calculation may proceed in parallel. Issue the memory access only after validation succeeds. This rule applies to the allocation base. It leaves individual access alignment, hardware page size, page table root alignment and other allocations independent. Descriptor alignment remains 16 bytes.

### 05f.3 — Transparent hardware support for unaligned accesses (decided)

Choose A from day one. The load/store unit handles ordinary scalar loads and stores at any byte alignment. Use a single word access when the requested bytes fit. Otherwise split the transfer across the necessary words, merging load bytes in little-endian order and using byte enables for partial stores. The bus width and protocol remain open.

Check the entire range before writing. With future paging, resolve and check all touched pages before committing any portion of a store. Ordinary split stores have no atomicity guarantee. Misaligned atomic operations trap and must never use this fallback.

### 05g.1 — Hardware size queries and runtime growth (decided)

Choose C. Native MEMORY.SIZE reads PAGE_COUNT from the selected memory descriptor and returns the count in the memory's declared index width. The translator lowers Wasm memory.grow to a trusted runtime call. There is no dedicated native growth instruction. The service interface and controlled entry mechanism remain open.

The runtime checks the requested delta against applicable limits without overflow. On success, preserve existing data, zero the new region before making it visible, publish the updated descriptor to all users under 22f and return the previous page count. On failure leave memory unchanged and return −1 in the memory's index width.

### 05g.2 — Growth policy by backing mode (decided)

Allocation policy stays in the runtime. No new ISA fields or instructions are required.

- **Contiguous, first implementation.** Reserve configurable physical capacity at instantiation and keep BASE fixed. Only PAGE_COUNT pages are visible. Growth must fit both the reservation and applicable Wasm limits. Return −1 without changes if it cannot fit. Skip relocation for now.
- **Paged, when supported.** On growth, allocate and map the physical frames needed for the additional Wasm pages. Preserve existing mappings. Publish the larger PAGE_COUNT only after the new region is mapped and zeroed. Roll back partial allocations on failure.

Both modes follow 05g.1. All bindings to a shared memory observe the same growth.

### 05h — Independent per-binding read and write permissions (decided)

The protected 64-bit memory binding uses the four low bits made available by 16-byte descriptor alignment. Mask all four bits before dereferencing. This applies only to linear memory bindings.

| Bits | Meaning |
| --- | --- |
| 63–4 | Descriptor address bits 63–4 |
| 3–2 | Reserved for future use |
| 1 | W permits writes |
| 0 | R permits reads |

Read and write are independent. Check the binding used for each access, even when several bindings share a descriptor. Loads require R, stores require W and atomic read-modify-write operations require both. Nonempty bulk copies require R on the source and W on the destination. Zero-length operations follow 13y. Enforce the same permissions in software helpers. Restricted bindings are a platform extension.

No growth bit. The runtime determines growth policy under 05g. Neither permission authorizes access beyond the current visible size. Trusted software enforces physical alias protection when establishing or changing writable mappings (22b).

### 05i — Transparent memory descriptor register bank (decided)

Parameterize the implementation with MEMORY_DESCRIPTOR_REGISTER_COUNT (N), initially 2 or more. This bank adds no architectural registers or saved thread state. For the active MCP, memory index i below N selects entry i directly. Fill invalid entries lazily from the protected binding and descriptor. Higher indices use the ordinary lookup in 05c. Memory 0 follows the same rules as every other index.

Each entry caches the translation word (64 bits), the logical size word (64 bits), the binding's R and W bits and a valid bit. Two entries require 262 data and status bits. Aliases of one descriptor retain distinct permissions.

Invalidate the whole bank on MCP changes and context installation, including when an incoming context reuses the same MCP. Preserve entries across ordinary same-instance calls and returns. Publish binding and descriptor updates, including growth through an alias, at one of the invalidation boundaries in 22f. Defer selective invalidation.

Verification cases: exercise both resident indices with different rights to the same memory, index N via fallback, same-instance calls, cross-instance returns and growth through an alias.

## 06 — Native linear memory paging (future implementation)

### 06a — 64 KiB hardware pages for linear memories (decided)

Choose B for the first paging implementation. One 64 KiB hardware page backs one standard Wasm growth unit. The first microcontroller remains contiguous-only. This decision does not prescribe page sizes for code, stacks, kernel allocations or page table storage.

After the logical bounds checks, split the effective address into a 48-bit linear page number (bits 63–16) and a 16-bit byte offset (bits 15–0). Contiguous mode adds the base page number. Paged mode looks up the physical frame through the selected memory's page table root. Both preserve the low 16 bits. An access spanning pages must resolve both mappings.

### 06b — Variable-depth hierarchical page tables (decided)

Each paged linear memory has a radix tree with an explicit starting level in its protected memory descriptor. The runtime chooses a depth sufficient for the visible page count and may choose a deeper tree ahead of growth. The walker starts at that level and descends to level 0 for the leaf mapping. Depth is independent of the current page count.

On growth beyond the root's coverage, the runtime can place the existing root under entry zero of a new root, preserving all existing mappings. Publish root, starting level and visible size consistently and invalidate stale translations. Contiguous mode requires no page walk.

### 06c — 13-bit indices and one physical frame per page table (decided)

Choose C. Each table, including the root, occupies one 64 KiB-aligned physical frame containing 8,192 eight-byte entries. The 48-bit linear page number uses 13 bits per level except L3, where only 9 bits remain. A four-level root uses entries 0–511 but still occupies a full frame. Bits 15–0 select the byte within the data page.

| Starting level | Index bits in the linear byte address | Maximum covered bytes | Walk levels |
| --- | --- | --- | --- |
| L0 | 28–16 | 512 MiB | 1 |
| L1 | 41–29 | 4 TiB | 2 |
| L2 | 54–42 | 32 PiB | 3 |
| L3 | 63–55 | 16 EiB | 4 |

At each level, entry_address = aligned_table_base OR (index << 3). The runtime must choose a starting level that covers PAGE_COUNT so valid addresses cannot alias through omitted high bits. See 06e for entry interpretation.

### 06d — Separate translation and logical size words (decided)

Choose C. The authoritative bit layout is in 05e. The root frame, starting level and paging mode travel together in word 0. In paged mode the walk visits ROOT_LEVEL + 1 levels. The size word is independent of the translation format.

When promoting the root, initialize the new hierarchy and preserve old mappings before publishing the translation word. Make the larger count visible only once the new mapping and zeroed pages are ready. Separate words do not guarantee a consistent snapshot. Synchronize readers and invalidate stale cached state per 05i.

### 06e — Explicit VALID and LEAF bits (decided)

Choose C. The first paging implementation supports only 64 KiB leaves at L0. Each 64-bit page table entry (PTE) uses bit 0 for VALID. In valid entries, bit 1 is LEAF and bits 16–63 hold the physical frame number. Leaf bits 2–3 hold permissions per 06f and bits 4–5 hold tracking state per 06g. See 06h for software and reserved bits.

| Level | VALID | LEAF | Initial walker behavior |
| --- | --- | --- | --- |
| Any | 0 | Either | Fault as unmapped. Do not follow the frame number. |
| L1–L3 | 1 | 0 | Descend to the child page table. |
| L0 | 1 | 1 | Map one 64 KiB data frame, including frame zero. |
| L1–L3 | 1 | 1 | Fault as an unsupported large mapping. |
| L0 | 1 | 0 | Fault as a malformed entry. |

Higher-level leaf mappings are deferred. Fault delivery and recovery are separate decisions.

### 06f — Independent leaf read and write permissions (decided)

Choose B. In a valid L0 leaf, bit 2 is R and bit 3 is W. All four combinations are legal, including write-only and no access. Non-leaf entries impose no permission checks. Contiguous memories retain the binding checks in 05h.

For each paged access, effective R = binding.R AND leaf.R and effective W = binding.W AND leaf.W. Apply 05h to these effective permissions, including on cached translations. Atomic read-modify-write requires both bits. Check both pages of a split store before writing either part.

A denied leaf access raises a page protection fault. Bindings sharing a descriptor share leaf restrictions but retain their own binding permissions. See 06o for local TLB invalidation scopes. Fault recovery remains open.

### 06g — Software-managed accessed and dirty bits (decided)

Choose B. Valid leaves use bit 4 for ACCESSED (A) and bit 5 for DIRTY (D). The initial page walker only reads PTEs. Defer hardware-managed updates.

Check permissions before tracking, including on cached translations. Reads require A. Writes require both A and D. If a required bit is clear, raise a recoverable tracking fault before the data access. Check both pages before committing any part of a split store.

Software sets the required bits, invalidates stale translations and retries the instruction. A first write can set both bits in one handler invocation. Setting both bits at mapping time disables tracking faults for that mapping. Clearing bits to restart tracking also requires invalidating stale translations. D conservatively indicates a possible write because a retry may never complete.

### 06h — Software use of page table entries (decided)

Choose B. In valid entries at every level, bits 6–9 are OS-defined and ignored by hardware. Bits 10–15 are reserved for future architectural use.

The walker checks VALID first. When VALID = 0, software may use bits 1–63 without restriction. Every such entry raises an unmapped page fault regardless of the payload. Hardware neither interprets nor follows the payload.

### 06i — Reserved bits in valid entries (decided)

Choose B. After checking VALID, the walker applies the following zero checks before using the frame number. Any violation raises a malformed PTE fault.

| Entry | Bits that must be zero | Check mask |
| --- | --- | --- |
| Valid leaf | 10–15 | `0xFC00` |
| Valid non-leaf | 10–15 and 2–5 | `0xFC3C` |

Both checks exclude OS-defined bits 6–9. Invalid entries bypass these checks and fault as unmapped regardless of payload (06h).

### 06j — Unified translation lookaside buffer (decided)

Choose C. The first paging implementation includes one transparent translation lookaside buffer (TLB) shared across all paged linear memories, including those accessed through the descriptor fallback path (05i). Contiguous memories bypass the TLB. The entry count is an implementation parameter with no fixed architectural value.

A hit skips the page walk. Logical bounds, current binding permissions, leaf permissions and A/D checks still apply. A miss invokes the page table walker. See 06l for associativity, 06m for indexing and 06n for replacement.

### 06k — TLB address-space identity (decided)

Choose C. The 48-bit root physical frame number and 2-bit ROOT_LEVEL from the memory descriptor identify the address space. A hit requires a valid entry matching both fields and the 48-bit linear page number. The same root frame interpreted at different levels yields distinct keys.

Bindings that share a page table and root level may reuse translations. Cache the physical frame number and leaf R/W/A/D state. Check the current binding's permissions and logical bounds separately on every access. Invalidate stale translations before reusing a root frame for a different address space (06o).

### 06l — Parameterizable set-associative TLB (decided)

Choose B. TLB_ENTRY_COUNT and TLB_WAY_COUNT are positive integer implementation parameters. The way count must divide the entry count evenly. TLB_SET_COUNT = TLB_ENTRY_COUNT / TLB_WAY_COUNT. No particular entry or way count is required by the ISA.

Each translation can occupy any way in its selected set. A lookup checks that set using the match criteria in 06k. One way gives a direct-mapped TLB. One set gives a fully associative TLB.

### 06m — TLB set selection (decided)

Choose B. TLB_SET_COUNT must be a power of two, including one. The indexing algorithm is implementation-defined. The initial implementation uses the linear page number and root physical frame number from 06k:

```text
SET_INDEX = (PAGE_NUMBER XOR ROOT_FRAME_NUMBER) AND (TLB_SET_COUNT - 1)
```

With one set the mask is zero, so every lookup selects set zero. All configurations check the full identity in 06k, including ROOT_LEVEL, before accepting a hit.

### 06n — TLB replacement policy (decided)

Choose A. On a fill, use an invalid way in the selected set whenever one is available. The policy for choosing among valid ways is implementation-defined.

The initial implementation uses an independent round-robin pointer per set. When the set is full, replace the indicated way and advance the pointer modulo TLB_WAY_COUNT. Hits and fills into invalid ways leave the pointer unchanged. A one-way set needs no pointer.

### 06o — TLB invalidation scope (decided)

Choose C. The first paging implementation supports three privileged invalidation operations on the executing core (16e).

| Operation | Entries invalidated on the local core |
| --- | --- |
| `TLB.FLUSH` | All entries |
| `TLB.FLUSH.SPACE` | All entries matching the root physical frame number and ROOT_LEVEL |
| `TLB.FLUSH.PAGE` | All entries matching that address-space identity and the specified linear page number |

These scopes apply across all bindings sharing the matching translations. Descriptor bank invalidation follows 05i. The initial contiguous-only profile reserves the corresponding selectors. Defer multicore synchronization.

### 06p — Targeting selective TLB invalidations (decided)

Choose B. Selective invalidations consume the existing 64-bit translation word (05e, descriptor offset 0x00) directly from the operand stack. Hardware extracts FRAME and ROOT_LEVEL to match the identity in 06k. No descriptor lookup or active MCP binding is needed. Software can retain the old translation word across a root change and invalidate the old address space afterward.

| Operation | Stack inputs, deepest first | Results |
| --- | --- | --- |
| `TLB.FLUSH` | None | None |
| `TLB.FLUSH.SPACE` | Translation word | None |
| `TLB.FLUSH.PAGE` | Translation word, linear page number (byte address shifted right by 16) | None |

### 06q — Local TLB invalidation ordering and completion (decided)

Choose B. All three operations in 06o are synchronous and self-ordering on the executing core. Within the selected scope, completion guarantees that subsequent page walks observe the core's earlier page table writes, no in-flight walk can reinstall a stale translation, and later accesses cannot use a pre-update mapping or stale permissions or tracking state.

No additional fence is required for these local page table updates. Software must select a scope covering every affected translation. Publish binding and descriptor updates under 22f. Defer asynchronous invalidation and multicore synchronization.

### 06r — Cache valid translations only (decided)

Choose A. Only structurally valid, supported leaf mappings may populate the TLB. Cache the physical frame and leaf R/W/A/D bits even if the triggering access faults on permissions or tracking. Recheck access rights and tracking state on every hit. Changes to cached leaf state still require invalidation under 06o–06q.

Do not cache unmapped entries, malformed entries or unsupported large mappings. Installing a previously absent mapping creates no cached fault to clear. This does not remove the need to publish the new PTE or invalidate any stale positive translation.

### 06s — Lowest-address-first fault priority (decided)

Choose A. After whole-access logical bounds checks, report page faults for a split scalar load or store in ascending linear address order. If both pages fault, report the lower page's fault first, regardless of fault type or the order in which hardware completes the checks. Parallel checks are permitted.

No part of a split store commits until both pages pass all checks. Misaligned atomics trap without splitting.

### 06t — First faulting byte address (decided)

Choose B. Report the first byte of the access within the faulting page selected by 06s as a 64-bit linear memory byte address. If the first page faults, report the original effective address. If only the second page faults, report its starting address.

For an eight-byte load at `0xFFFC`, report `0xFFFC` if the first page faults, including when both pages fault. Report `0x10000` if only the second page faults.

### 06u — Memory identity on a page fault (decided)

Choose A. Report the memory index used by the faulting instruction alongside the linear byte address from 06t. The handler uses the interrupted module's saved MCP to locate its memory binding table and selects the reported index. This identifies the exact binding and its permissions even when several bindings share a descriptor. The handler can follow the binding to the descriptor for the translation word and logical size.

### 06v — Access type on a page fault (decided)

Choose B. Report independent R and W bits describing the access the instruction attempted, regardless of which permissions were granted or which check failed.

| R | W | Attempted access |
| --- | --- | --- |
| 0 | 0 | Reserved |
| 1 | 0 | Load, including atomic load |
| 0 | 1 | Store, including atomic store |
| 1 | 1 | Read-modify-write, including compare-and-exchange |

These bits describe intent and do not imply that a write occurred. No separate atomic flag is required.

### 06w — Page fault cause reporting (decided)

Choose B. Report a single page fault exception with a 3-bit cause field for the page selected by 06s.

| Code | Cause | Condition |
| --- | --- | --- |
| `000` | UNMAPPED | VALID is clear, regardless of payload |
| `001` | PROTECTION | Leaf permissions deny the attempted access |
| `010` | TRACKING | A required A or D bit is clear |
| `011` | MALFORMED | Invalid PTE structure or nonzero reserved bits in a valid PTE |
| `100` | UNSUPPORTED | A higher-level leaf requests an unsupported mapping size |
| `101`–`111` | Reserved | Future extensions |

Check permissions before tracking (06g). For TRACKING, the handler uses the attempted access bits from 06v to determine which tracking bits to set.

### 06x — Page fault level reporting (decided)

Choose B. Include a 2-bit level in each page fault report. Encode the level of the faulting PTE as `00` for L0, `01` for L1, `10` for L2 and `11` for L3. Use the actual level where the walk failed, independent of the starting ROOT_LEVEL.

On a TLB hit, report the mapped leaf's level for protection and tracking faults. This is always L0 in the first paging implementation. Omit the physical PTE address.

### 06y — Faulting memory index width (decided)

Choose C. Report the module-local memory binding index from 06u as an unsigned 32-bit field for both Memory32 and Memory64. The faulting linear byte address remains 64 bits (06t). The extended memory encodings in 16e carry the complete index.

### 06z — Page fault metadata layout (decided)

Choose A. The architectural page fault payload consists of two 64-bit words (16 bytes total). Bit numbering starts at zero in each word.

| Word | Bits | Field | Meaning |
| --- | --- | --- | --- |
| 0 — FAULT_ADDRESS | 63–0 | ADDRESS | First faulting linear byte address (06t) |
| 1 — FAULT_INFO | 63–44 | RESERVED | Reserved for future extensions |
| 1 — FAULT_INFO | 43–41 | WIDTH | Attempted memory access width (08v) |
| 1 — FAULT_INFO | 40–39 | BOUNDS_REASON | Zero for page faults (08u) |
| 1 — FAULT_INFO | 38–37 | LEVEL | Faulting page table level (06x) |
| 1 — FAULT_INFO | 36–34 | CAUSE | Page fault cause (06w) |
| 1 — FAULT_INFO | 33 | W | Attempted write (06v) |
| 1 — FAULT_INFO | 32 | R | Attempted read (06v) |
| 1 — FAULT_INFO | 31–0 | MEMORY_INDEX | Unsigned module-local memory index (06u, 06y) |

Deliver these words as INFO_0 and INFO_1 respectively (08n). The interrupted CCP points to the saved context containing the interrupted MCP at offset 0x08 (08j).

## 07 — Wasm globals

### 07a — Global storage and sharing (decided)

Choose C. The trusted translator selects direct or indirect addressing for each GLOBAL.GET and GLOBAL.SET. The instruction's mode determines how to interpret the selected 64-bit slot under GLOBALS (MCP + 0x00). No runtime tag is needed.

- Direct access reads or writes an inline value. Use this mode for locally defined globals.
- Indirect access follows a protected pointer to the authoritative value. Use this mode for imported mutable globals. An indirect store updates the value and preserves the pointer.

An exported local can remain inline. Importers can point to that slot as long as the runtime keeps its address valid for the lifetime of their bindings.

### 07b — Unified global binding array (decided)

Choose A. GLOBALS points to one 8-byte-aligned array with one 64-bit slot per global, including imports. For original Wasm global index i, both modes use slot address `GLOBALS + 8 × i`. The translator preserves i without renumbering. Direct slots contain values and indirect slots contain pointers as defined in 07a.

### 07c — Imported immutable globals (decided)

Choose A. At instantiation, the runtime copies each immutable import's value into the importing instance's direct slot at its original Wasm index. The translator emits direct GLOBAL.GET accesses. Instances can share translated code while holding different imported values. For reference types, copy the opaque reference and preserve its identity and lifetime rules.

| Global category | Slot contents | Addressing mode |
| --- | --- | --- |
| Locally defined, mutable or immutable | Value | Direct |
| Imported immutable | Copied value | Direct |
| Imported mutable | Pointer to shared value | Indirect |

### 07d — Global mutability enforcement (decided)

Choose A. The trusted translator rejects any GLOBAL.SET targeting a global declared immutable. At instantiation, the runtime verifies each imported global's type and mutability against the module's declaration before establishing its binding. Hardware performs no mutability check for either direct or indirect GLOBAL.SET.

### 07e — Global index validation (decided)

Choose A. The trusted translator validates every GLOBAL.GET and GLOBAL.SET index against the module's declared globals, including imports. At instantiation the runtime provides an array covering all validated indices and ensures slot address calculations cannot overflow. Neither addressing mode requires an architectural hardware bounds check or a CPU-visible global count.

### 07f — Global instruction operands (decided)

Choose A. Both GLOBAL.GET and GLOBAL.SET encode the original Wasm global index as an unsigned slot index, inline or in an extended operand record (16c). Zero-extend the index to the address width before computing `GLOBALS + (index << 3)`. Direct mode accesses the value at that address. Indirect mode follows the pointer stored there without scaling the pointer.

### 07g — Flattened mutable global bindings (decided)

Choose A. At instantiation, the runtime resolves each mutable global import to the address of its authoritative value. If the exporter is itself an importer, copy the pointer held in its slot. Never store the address of an intermediate pointer slot.

Every indirect GLOBAL.GET or GLOBAL.SET follows exactly one pointer regardless of re-export depth. The runtime keeps the authoritative storage alive at a stable address while any binding can access it. Downstream accesses do not depend on intermediate re-exporters remaining live.

### 07h — Lifetime of exported global storage (decided)

Choose C. The runtime owns global storage lifetimes. The authoritative value must remain valid at a stable address until the last binding to it is released, even if the defining instance stops executing. The runtime may retain the whole instance or independently retain the globals array and required dependencies. The CPU imposes no retention strategy and performs no lifetime tracking.

### 07i — Global value transfer width (decided)

Choose A. In both direct and indirect modes, GLOBAL.GET pushes one complete 64-bit value slot and GLOBAL.SET pops and stores one complete 64-bit value slot. Neither instruction encodes a value type or transfer width. Apply 04e to all global values, including those initialized by the runtime. Preserve zero upper bits for i32 and f32, exact floating-point bits and opaque reference values.

### 07j — Global transfers and local interrupts (decided)

Choose B. Each direct or indirect GLOBAL.GET and GLOBAL.SET is indivisible with respect to interrupts on the executing core. A local handler sees either the state before the instruction or the state after it, including the operand stack. Even on a narrow bus, a handler cannot observe a torn global store or cause a resumed load to combine parts of two values.

Defer system-wide atomicity for ordinary global transfers across cores and other memory masters. Existing requirements for explicit Wasm atomic instructions remain unchanged.

## 08 — Privilege model

### 08a — Single execution mode with trusted translation (decided)

Choose A. Firmware, the kernel and applications initially share one hardware execution mode. There is no architectural privilege field or hardware mode check. Assign system instructions a dedicated primary-opcode range (16b) so later implementations can add hardware privilege enforcement. Direct stack bounds register access (04g) and TLB invalidation (06o) belong to this class.

Throughout this design, privileged operations are restricted to authorized system code. The trusted translator excludes system instructions from application code. The platform must protect translated code and metadata, restrict transfers into system code to authorized entry points, and preserve control-flow integrity across traps and context restoration (04f.1). The CPU will execute a system instruction if reached, so these software guarantees are essential. Hardware stack bounds, linear memory bounds and permission checks remain in force.

### 08b — Translator-recognized Wasm system imports (decided)

Choose A. Authorized firmware and kernel modules express system operations through standard Wasm function imports. The platform defines the import names and signatures. The trusted translator checks the signature and platform authorization before lowering a direct call to the corresponding native system operation, bypassing the ordinary imported-call sequence. No custom Wasm opcodes are required.

Declaring a system import grants no authority. Reject unauthorized system imports and prevent application code from obtaining raw system operations through bindings, re-exports or function references. Applications may use authorized service entry points under 08a.

### 08c — Per-import system authorization (decided)

Choose C. During trusted translation, check every requested system import against the module's platform-approved permissions. Reject translation if any requested system import lacks authorization. Software may group permissions for convenience. Expand groups into individual grants before checking imports. No hardware permission groups are required.

Reusing a cached translation must preserve these checks. The platform must verify that the current grants cover all system imports required by the artifact. Authorization to invoke an operation alone does not validate dynamic resource arguments.

### 08d — Externally supplied authorization policy (decided)

Choose C. Trusted platform software supplies the translator with the approved system imports for the specific module being translated. The initial firmware build uses static configuration. A future trusted loader can supply grants through the same interface. Modules cannot grant themselves permissions. Without an explicit grant, the translator denies the system import under 08c.

### 08e — Resource limits on system operations (decided)

Choose A + C. Grant a raw system import only to components trusted with that operation across its full resource scope. Per-import authorization still applies (08c–08d). Once authorized, the raw instruction performs no caller-specific resource authorization.

Restricted drivers and applications use trusted service functions. The service enforces resource policy before issuing a raw instruction, for example by selecting a fixed interrupt line or validating a requested line against the caller's grants. Keep this policy in software.

### 08f — Authority for restricted service calls (software-defined)

The kernel or runtime chooses how services determine resource rights. The ISA prescribes no caller identity mechanism. The saved MCP in a reused tail-call frame identifies the return context and may differ from the immediate caller (04i).

### 08g — Independent stack-pair switching (decided)

Choose D. Ordinary cross-module calls retain the active operand and call stacks. Trap and interrupt entry must support switching to an independent pair even when either or both interrupted stacks are full. Entry cannot require a push or any additional capacity on either interrupted stack.

Preserve the interrupted SP, FP, SB, SL, CSP, CSB and CSL and install the target pointers and bounds as a consistent set (04g). Preserve both stacks under 20a. Software controls stack ownership, allocation and lifetime, including whether pairs belong to threads, cores or particular handlers.

### 08g.1 — OS service entry through ordinary module calls (decided)

Expose OS services as authorized Wasm function imports. Use the ordinary cross-module call machinery (04p), including tail calls where applicable. Service entry installs the target MCP and retains the caller's stack pair. Normal capacity checks apply. Insufficient capacity triggers a stack overflow trap before service entry.

Keep independent stack-pair switching for traps, interrupts and explicit context management by trusted software. Defer a dedicated `SYSCALL` instruction. The mechanism for selecting the trap-entry stack pair is separate from ordinary service calls.

### 08h — Protected trap-entry descriptor (decided)

Choose C. The 64-bit architectural Trap Context Pointer (TCP) identifies a protected memory-resident descriptor supplying the target stack pair for trap and interrupt entry. Hardware must be able to read it independently of the interrupted module's MCP, linear memories and stacks, including on a cache miss.

Hardware may cache the descriptor transparently while preserving the program-order visibility guarantee in 22i. The protected descriptor remains authoritative. See 09e for entry failure handling and 09q for nesting termination.

### 08i — Universal execution context format (decided)

Choose C. Explicit hardware context switches, trap entry and trap return share one execution context format. Its core state comprises nine 64-bit registers (72 bytes): PC, MCP, SP, FP, SB, SL, CSP, CSB and CSL. Preserve cached operands as required by 04a.

Trap entry preserves the interrupted context, including its resume PC, and installs the handler context identified by the pointer in 08h. The saved resume PC is distinct from the handler's entry PC. For a retryable execution fault it identifies the faulting instruction. For a fetch fault it identifies the instruction the CPU needed to fetch (21a). For an interrupt it identifies the next instruction to execute. Trap return restores the selected saved context, including its PC.

See 08k for the save destination, 08n for trap metadata delivery, 08o for dispatch, 09p–09q for nested trap entry and 09r for processor status.

### 08j — Universal execution context descriptor layout (decided)

Choose C for size and layout. As revised by 09c, each universal execution context descriptor occupies 128 bytes at a 128-byte-aligned address. Offsets are in bytes from the descriptor base. Each row is one 64-bit field. The address fields hold physical byte addresses on the first core (22a).

| Offset | Field |
| --- | --- |
| 0x00 | PC |
| 0x08 | MCP |
| 0x10 | SP |
| 0x18 | FP |
| 0x20 | SB |
| 0x28 | SL |
| 0x30 | CSP |
| 0x38 | CSB |
| 0x40 | CSL |
| 0x48 | CCP (08l) |
| 0x50 | TCP (09p) |
| 0x58 | STATUS (09r) |
| 0x60 | Reserved |
| 0x68 | Reserved |
| 0x70 | Reserved |
| 0x78 | Reserved |

The nine core fields plus CCP, TCP and STATUS occupy 96 bytes. Software initializes the four reserved words at 0x60–0x7F to zero and must not use them for private data. Hardware ignores them on load and leaves them unchanged on save (25q). A 128-byte array stride preserves 128-byte alignment.

### 08k — Current Context Pointer (decided)

Choose A. The dedicated 64-bit architectural Current Context Pointer (CCP) identifies the protected, writable universal context descriptor (08j) for the running context. On entry, hardware captures the interrupted state, including the resume PC, against the pre-entry CCP. Synchronous traps save it to that descriptor and make both interrupted stacks current in memory (20a). For asynchronous interrupts, the frozen execution bank may hold the authoritative state while the descriptor write is deferred (10l). The save consumes no additional space on either interrupted stack.

CCP selects the outgoing save destination. TCP selects the incoming handler context. The save must preserve the incoming descriptor and any earlier context still needed for return.

### 08l — CCP in the universal execution context (decided)

Choose B. Save the outgoing CCP at offset 0x48 and automatically restore CCP from the incoming descriptor at the same offset on every context load, including trap entry and return. Retain the pre-switch CCP as the destination of any deferred save (08k). The new CCP must be active before another trap can save the incoming context.

A thread descriptor may point to itself. A reusable handler entry descriptor may point to separate writable save storage. Each simultaneously suspended context needs distinct storage.

### 08m — Interrupted CCP as a handler argument (decided)

Choose B. Capture the pre-entry CCP before loading the handler context. Pass it as the first 64-bit argument on the newly installed handler operand stack. This argument identifies the interrupted context even while its memory image is deferred (08k, 10l). The active CCP identifies the handler's own save destination (08l).

Use the handler's incoming next-free SP for the first argument slot and include its eight bytes in the argument capacity check (08n, 25r). No space is consumed on the interrupted stacks. No previous-context register or descriptor backlink is required.

### 08n — Fixed trap handler argument layout (decided)

Choose A. Every trap and interrupt delivers four consecutive 64-bit arguments on the handler operand stack. Before writing any argument, require SL − SP ≥ 32 in the incoming context. The first slot at the incoming SP becomes the handler function’s parameter base when the stub calls it (25r).

| Offset from parameter base | Argument | Meaning |
| --- | --- | --- |
| 0x00 | INTERRUPTED_CCP | Address of the saved interrupted context |
| 0x08 | CAUSE | Trap or interrupt cause |
| 0x10 | INFO_0 | First event-specific word |
| 0x18 | INFO_1 | Second event-specific word |

Always supply all 32 bytes. Zero every unused field, including unused bits within a partially populated word. For a page fault, CAUSE identifies the page fault class, INFO_0 carries FAULT_ADDRESS and INFO_1 carries FAULT_INFO with its 3-bit page fault reason (06z).

### 08o — Single trap entry point with software dispatch (decided)

Choose A. All traps and interrupts enter at the PC stored at offset 0x00 in the active TCP descriptor (08j). Hardware supplies the four arguments in 08n. The descriptor PC selects a trusted entry stub that calls the handler function (25r). Handler software dispatches on CAUSE and uses INFO_0 and INFO_1 as needed. The handler returns the selected context descriptor pointer to the stub (25s). The interrupted resume PC remains in the saved context identified by INTERRUPTED_CCP. Defer hardware vectoring.

### 08p — Trap cause encoding (decided)

Choose B. Encode the 64-bit CAUSE argument from 08n as follows.

| Bits | Field | Meaning |
| --- | --- | --- |
| 63 | I | 0 for a synchronous trap, 1 for an asynchronous interrupt |
| 62–16 | Reserved | Hardware supplies zero in all 47 bits |
| 15–0 | CODE | Unsigned 16-bit cause code within the selected category |

Trap and interrupt codes have independent namespaces. Software can extract CODE with `CAUSE & 0xFFFF`. The page fault reason remains in INFO_1 (06z).

### 08q — Synchronous trap code allocation (decided)

Choose C. Group related synchronous trap codes into numeric ranges. Assign distinct codes when the handler needs a different recovery path. Put finer distinctions and event-specific data in INFO_0 and INFO_1. For example, PAGE_FAULT uses one code with its detailed reason in INFO_1 (06z).

The ranges organize the flat 16-bit CODE namespace from 08p. They introduce no additional hardware dispatch fields. Decide individual assignments by group.

### 08r — Instruction trap codes (decided)

Allocate synchronous codes 0x0000–0x000F to instruction traps. All four defined traps save the PC of the faulting instruction in the interrupted context.

| Code | Name | Trigger | INFO_0 | INFO_1 |
| --- | --- | --- | --- | --- |
| 0x0000 | ILLEGAL_INSTRUCTION | Reserved opcode, reserved subopcode or other invalid native encoding (16b) | Raw instruction bits | Zero |
| 0x0001 | UNIMPLEMENTED_INSTRUCTION | Recognized instruction without hardware support | Raw instruction bits | Zero |
| 0x0002 | UNREACHABLE | Explicit Wasm unreachable | Zero | Zero |
| 0x0003 | BREAKPOINT | Explicit debugging breakpoint | Breakpoint identifier | Zero |
| 0x0004–0x000F | Reserved | Future extensions | — | — |

Zero-extend the raw 32-bit instruction word to 64 bits. For UNIMPLEMENTED_INSTRUCTION, preserve the input operands and commit no result before trapping. After successful emulation, advance the saved PC by 4 bytes. If emulation itself raises a Wasm trap, deliver that outcome instead (03b). The debugger controls resumption after BREAKPOINT.

### 08s — Arithmetic trap codes (decided)

Choose B. Allocate synchronous codes 0x0010–0x001F to arithmetic traps.

| Code | Name | Trigger |
| --- | --- | --- |
| 0x0010 | INTEGER_DIVIDE_BY_ZERO | Integer division or remainder with a zero divisor |
| 0x0011 | INTEGER_OVERFLOW | Signed division of the minimum representable integer by −1 |
| 0x0012 | INVALID_CONVERSION | Trapping float-to-integer conversion of NaN or a value whose truncated result is outside the destination range |
| 0x0013–0x001F | Reserved | Future extensions |

For all three traps, save the faulting PC, preserve the original operands and commit no result. Supply the zero-extended raw native instruction bits in INFO_0 and zero in INFO_1. Software emulation must deliver the same trap state as hardware execution, identifying the original instruction (08r).

### 08t — Linear memory trap codes (decided)

Allocate synchronous codes 0x0020–0x002F to linear memory traps.

| Code | Name | Trigger | INFO_0 |
| --- | --- | --- | --- |
| 0x0020 | MEMORY_OUT_OF_BOUNDS | Logical range failure or unsigned address arithmetic overflow (05f.1) | Low 64 bits of the effective start address (08u) |
| 0x0021 | MEMORY_PROTECTION | Binding permissions deny access (05h) | Effective start address |
| 0x0022 | PAGE_FAULT | Page walk, leaf permission or tracking fault | First faulting byte (06t) |
| 0x0023 | ATOMIC_MISALIGNED | Atomic access violates natural alignment | Effective start address |
| 0x0024–0x002F | Reserved | Future extensions | — |

For all four, INFO_1 carries the memory index in bits 31–0 and attempted R and W in bits 32 and 33 respectively. PAGE_FAULT retains the reason and level in bits 34–38 per 06z. MEMORY_OUT_OF_BOUNDS uses bits 40–39 for the bounds failure reason (08u). Zero unused fields per 08n.

Save the faulting PC. For scalar instructions preserve the original operands and commit no result or partial data write. For progressive bulk instructions preserve committed progress and the remaining operands under 13o–13w. All four traps report access width per 08v and follow the priority rules in 08w.

### 08u — Address overflow reporting (decided)

Choose B. For MEMORY_OUT_OF_BOUNDS, report the first failed check in the calculation order defined by 05f.1.

| INFO_1 bits 40–39 | Reason | INFO_0 |
| --- | --- | --- |
| `00` | Logical bounds violation | Effective start address |
| `01` | Effective start address overflows 64 bits | Low 64 bits of the effective start address |
| `10` | Last-byte calculation overflows 64 bits | Full effective start address |
| `11` | Reserved | — |

On start overflow, the truncated sum is diagnostic only. Never use it for a memory access or continue to the last-byte check. Other trap classes leave this field zero.

### 08v — Memory access width reporting (decided)

Choose B. All four linear memory traps in 08t encode the attempted transfer width in INFO_1 bits 43–41. Report the full memory access width even for split accesses. For example, i64.load8_u reports one byte regardless of its 64-bit result.

| Bits 43–41 | Meaning |
| --- | --- |
| `000` | 1 byte |
| `001` | 2 bytes |
| `010` | 4 bytes |
| `011` | 8 bytes |
| `100` | 16 bytes (future SIMD) |
| `101` | Reserved for 32 bytes |
| `110` | Reserved for 64 bytes |
| `111` | Variable-length operation, actual length in preserved operand state |

### 08w — Priority across linear memory trap classes (decided)

Choose A. Hardware may evaluate checks in parallel but must report the first applicable failure in this architectural order, regardless of completion time.

1. Address arithmetic overflow, effective start before last byte (08u).
2. Logical bounds violation across the entire access.
3. Atomic misalignment.
4. Binding permission violation.
5. Page checks in ascending linear address order (06s). Within each page, check translation and leaf permissions before A/D tracking (06g).

For example, a tracking fault on the lower page takes priority over an unmapped upper page. No higher-priority failure may be masked by a faster check. For memory.copy, apply 13x across operands and evaluate page checks only for the current chunk in transfer order (13r, 13u).

### 08x — Stack overflow trap reporting (decided)

Choose C. Raise one synchronous STACK_OVERFLOW trap (0x0030) if either function-entry capacity check fails. Report both exact byte shortfalls, with zero for a stack that has enough space. Use overflow-safe arithmetic and clamp each subtraction at zero.

```text
required = 8 × (parameter_count + additional_local_count + max_temporary_slots)
INFO_0 = max(0, required − (SL − destination_frame_base))
INFO_1 = max(0, new_call_frame_bytes − (CSL − CSP))
```

Use the destination frame base from 04f.2 so existing arguments count once. Ordinary calls require 24 new call-stack bytes. Tail calls reuse the control record and require zero. Save the faulting PC and leave both interrupted stacks unchanged. Check before consuming operands, moving arguments, initializing locals or committing a frame so software can adjust capacity and retry.

### 08x.1 — Invalid direct stack-bound writes (decided)

Raise synchronous INVALID_STACK_BOUNDS (0x0031) when BOUNDS.SET fails the alignment or ordering checks in 04g. INFO_0 holds the attempted 64-bit bound. INFO_1 holds the zero-extended bound selector from 16e. Save the faulting instruction PC and leave the interrupted stacks and bounds unchanged, including the attempted bound on top of the operand stack.

### 08x.2 — Missing return record (decided)

RETURN, RETURN.PLACED and RETURN.PLACED.X raise synchronous INVALID_STACK_BOUNDS (0x0031) if CSP − CSB < 24. Check the available byte count before subtracting 24 from CSP. Save the faulting PC, leave both stacks and their bounds unchanged and issue no read of the caller record. Both INFO words are unused and zero under 08n. The BOUNDS.SET payload remains as specified in 08x.1.

### 08y — Table and reference trap codes (decided)

Allocate synchronous codes 0x0040–0x004F to table and reference traps. Save the faulting PC. An indirect call that fails a check must trap before entering the target.

| Code | Name | Trigger |
| --- | --- | --- |
| 0x0040 | TABLE_OUT_OF_BOUNDS | A table element index or range exceeds the table bounds |
| 0x0041 | NULL_REFERENCE | An operation requiring a non-null reference encounters null |
| 0x0042 | INDIRECT_CALL_TYPE_MISMATCH | The resolved target has an incompatible signature |
| 0x0043–0x004F | Reserved | Future extensions |

For all three table-based failures, INFO_0 carries the attempted element index (starting index for a range) and INFO_1 carries the module-local table index. Zero-extend indices to 64 bits. For operations without a table, zero both fields. Keep reference representations and signature identifiers out of the trap payload.

### 08z — Software-raised synchronous traps (decided)

Choose B. TRAP cause encodes a synchronous cause as an immediate. The trusted translator emits only causes approved for the operation being translated. Hardware sets the interrupt flag to zero. TRAP cannot synthesize an interrupt.

Read INFO_0 at SP − 16 and INFO_1 at SP − 8 without popping either slot. The translator accounts for both slots in peak operand depth and supplies zeros for unused fields. Save the interrupted context with SP unchanged and PC pointing to TRAP. Hardware supplies INTERRUPTED_CCP and delivers the standard four arguments through normal trap entry (08m–08o).

Restoring this context unchanged executes TRAP again. Any recovery that continues elsewhere must establish a valid continuation PC and matching operand stack state.

## 09 — Context restoration and trap return

### 09a — Context restore and switch instructions (decided)

Choose A + C. Both system instructions take a 64-bit target descriptor pointer from the top of the operand stack. They load the universal context (08j), including the target PC and the CCP stored at offset 0x48 (08l). The target descriptor address and its CCP may differ.

- CONTEXT.RESTORE transfers control without saving the outgoing context. The trap-entry stub uses it with the pointer returned by the handler function (25s). It can also start a thread or resume a selected saved context.
- CONTEXT.SWITCH requires prior materialization when targeting the authoritative frozen CCP (25t). On a successful switch, validate the target (09g), save the outgoing context to the current CCP, then install the validated target. Make both outgoing stacks current in memory per 20a. Later resumption remains subject to 10t.

Defer a dedicated TRAP.RETURN instruction. Both instructions follow the system import authorization rules in 08b–08e.

### 09b — CONTEXT.SWITCH continuation (decided)

Choose A. A successful CONTEXT.SWITCH saves the outgoing context as of instruction completion. Save the address of CONTEXT.SWITCH plus 4 bytes as PC and the pre-switch SP minus 8 bytes as SP. Consume exactly the target descriptor pointer and produce no return value. Preserve all lower live operands. Restoring the saved context resumes after the switch without software adjustment.

If the outgoing save fails, retain the pre-switch PC, SP and target pointer for fault delivery (25x). The continuation above applies only to a successful switch.

### 09c — Descriptor alignment and self-switch rejection (decided)

Choose A + D. Require 128-byte alignment for all universal execution context descriptors (08j). Distinct aligned descriptors in the same physical address space cannot partially overlap.

Before committing CONTEXT.SWITCH, hardware checks that the outgoing CCP and target descriptor address both have their low seven bits clear and that the target address differs from the pre-switch CCP. On failure, raise an invalid-context trap before writing either descriptor, consuming the target operand or installing any target state. Save the faulting PC for the trap. The post-instruction rule in 09b applies only to successful switches.

Compare the two descriptor addresses. A descriptor may still contain its own address in its CCP field (08l).

### 09d — Structural validation of incoming contexts (decided)

Choose B. On CONTEXT.RESTORE, CONTEXT.SWITCH and trap or interrupt entry, hardware checks descriptor alignment (09c) and validates the following incoming state before installing any target registers. For memory-based loads, including boot, read all 96 defined bytes successfully before reporting a field validation error (25v).

| Field | Required invariant |
| --- | --- |
| PC | 4-byte aligned (16a) |
| MCP | 64-byte aligned |
| SB, FP, SP, SL | All 8-byte aligned, with unsigned SB ≤ FP ≤ SP ≤ SL |
| CSB, CSP, CSL | All 8-byte aligned, with unsigned CSB ≤ CSP ≤ CSL |
| CCP | 128-byte aligned (08j) |
| TCP | Zero to disable trap entry (09q), otherwise 128-byte aligned (09p) |
| STATUS.IA | Explicit context loads cannot change IA from 0 to 1 (10t). Hardware entry follows 10s. |
| STATUS bits 63–2 | All zero on every context load, including handler and boot descriptors (25p) |

Trusted software establishes ownership, authorization, accessibility, valid control-flow targets and consistency between the saved code, stacks and module instance. Trap entry checks space for the four arguments (08n). The stub’s ordinary call checks the complete function frame and call record (25r). A structurally valid stack may be full.

### 09e — Fatal state on trap entry failure (decided)

Choose D. If trap or interrupt entry cannot safely save the interrupted state or establish the handler context, enter the architectural fatal state. Stop instruction execution, suppress further trap and interrupt entry, preserve available diagnostic state and signal the platform. A failed save may leave an incomplete context descriptor.

An invalid explicit context switch can still raise the normal invalid-context trap (09c) when the trap path is usable. If delivering that trap fails, enter the fatal state without trying to deliver another trap.

The platform controls recovery, including debugger intervention or reset. Defer dedicated emergency contexts.

### 09f — Fatal-state diagnostics (decided)

Choose B. While the core is in the fatal state, expose a mandatory FATAL indication and an 8-bit FATAL_REASON to the platform independently of normal trap delivery and memory writes. The reason describes why entry failed. The initiating trap's CAUSE is separate. Additional diagnostic state is implementation-defined.

| FATAL_REASON | Meaning |
| --- | --- |
| 0x00 | Unspecified fatal failure |
| 0x01 | Invalid outgoing CCP |
| 0x02 | Context save failure |
| 0x03 | Invalid TCP |
| 0x04 | Handler context load failure |
| 0x05 | Structurally invalid handler context (09d) |
| 0x06 | Insufficient operand stack space for the four handler arguments (08n, 25r) |
| 0x07 | Trap argument delivery failure |
| 0x08 | Invalid boot descriptor address (14b) |
| 0x09 | Boot descriptor physical access failure (14b) |
| 0x0A | Structurally invalid boot context (14b) |
| 0x0B–0xFF | Reserved |

### 09g — Invalid-context trap reporting (decided)

Choose B. For a rejected target of an explicit CONTEXT.RESTORE or CONTEXT.SWITCH, raise synchronous INVALID_CONTEXT (0x0050). INFO_0 holds the target descriptor address. INFO_1 holds one zero-extended failure reason.

| Reason | Meaning |
| --- | --- |
| 0x00 | Misaligned target descriptor address |
| 0x01 | Prohibited self-switch (CONTEXT.SWITCH only) |
| 0x02 | Misaligned PC |
| 0x03 | Misaligned MCP |
| 0x04 | Invalid operand stack alignment |
| 0x05 | Invalid operand stack bounds or pointer ordering |
| 0x06 | Invalid call stack alignment |
| 0x07 | Invalid call stack bounds or pointer ordering |
| 0x08 | Misaligned incoming CCP |
| 0x09 | Misaligned incoming TCP (zero is valid) |
| 0x0A | Explicit context load attempts to change IA from 0 to 1 |
| 0x0B | Nonzero reserved STATUS bits (25p) |

Validate before committing the outgoing switch save or installing target state. On rejection, preserve the faulting PC, target operand and active context until normal trap entry. Trap entry then saves the interrupted state under 08k. If delivery fails, follow 09e–09f.

### 09h — Invalid-context reason priority (decided)

Choose A. When multiple structural checks in 09g fail, report the lowest-numbered applicable reason in INFO_1. Hardware may evaluate independent checks in parallel. Completion order does not affect the reported reason. Target alignment and self-switch checks require no descriptor read.

For a memory target distinct from the authoritative frozen CCP, a required descriptor read failure takes priority over field validation errors (25v). Structural validation precedes the missing-save check (25u). A matching frozen CCP follows 10r or 25t.

### 09i — Shared physical access fault (decided)

Choose C. Use a common PHYSICAL_ACCESS_FAULT for failed physical accesses across CPU subsystems, including descriptor and binding accesses, page table walks, stack accesses, linear memory backing and device accesses. A failed physical read of a PTE raises PHYSICAL_ACCESS_FAULT. A successful read that finds an unmapped page raises PAGE_FAULT.

A failed physical read of the required instruction word raises PHYSICAL_ACCESS_FAULT with the instruction-fetch source and flags (09k, 09o). Save the architectural PC of the instruction being fetched, which can differ from the physical transaction address in INFO_0 (09j, 21a).

On the hardware execution path (25a), a failed read of a PC-relative operand record raises PHYSICAL_ACCESS_FAULT before the instruction commits any effects. Save the PC of the instruction that uses the record (16c). Report the operand-record source and read flags in 09k and 09o. Apply the restartability rules in 09m.

For an explicit CONTEXT.RESTORE or CONTEXT.SWITCH, a target descriptor read failure preserves the faulting PC, target operand and pre-instruction state for normal trap delivery. Do not commit the outgoing switch save or install the target. A physical access failure during trap entry follows the fatal-state rules in 09e–09f. The shared cause alone does not guarantee that a failed write or device operation is safe to retry.

If multiple required target descriptor reads fail during an explicit transfer, use the failed transaction with the lowest starting physical address for both INFO_0 and INFO_1 (25w).

An outgoing save failure during CONTEXT.SWITCH raises PHYSICAL_ACCESS_FAULT using the pre-switch state (25x). If the subsequent trap entry cannot safely save that state, apply 09e–09f.

For multiple failed writes during one explicit CONTEXT.SWITCH or CONTEXT.SAVE, report the lowest-address failed transaction among the writes issued for that save (25y).

### 09j — Physical access fault metadata (decided)

Choose B. Assign synchronous cause 0x0060 to PHYSICAL_ACCESS_FAULT. For an issued transaction, INFO_0 holds its 64-bit physical byte address and INFO_1 describes that failed transaction, which may be one of several accesses generated by a single instruction. For a scalar access rejected before issue, report the first offending physical byte address and the original access width (25e).

| INFO_1 bits | Field | Meaning |
| --- | --- | --- |
| 63–24 | RESERVED | Zero |
| 23–16 | REASON | Physical access failure reason |
| 15–8 | SOURCE | Origin of the physical access |
| 7 | ATOMIC | Participation in an architectural atomic operation (09o) |
| 6 | RESTARTABLE | Safe to resume from the saved architectural state (09m) |
| 5–3 | WIDTH | Failed transaction width or original scalar access width for rejection before issue (09n, 25e) |
| 2 | FETCH | Instruction fetch, implies R |
| 1 | W | Write direction under 09o and 25f |
| 0 | R | Read direction under 09o and 25f |

### 09k — Physical access source codes (decided)

Choose B. Encode the architectural resource accessed by the failed physical transaction in INFO_1 bits 15–8. A cache refill uses the underlying resource's code. For example, a memory descriptor refill uses 0x0D even when a linear memory load triggered it.

| SOURCE | Architectural resource |
| --- | --- |
| 0x00 | Unknown |
| 0x01 | Instruction fetch |
| 0x02 | Operand stack |
| 0x03 | Call stack |
| 0x04 | Module context header |
| 0x05 | Shared module metadata |
| 0x06 | Global binding or value |
| 0x07 | Function binding |
| 0x08 | Function descriptor |
| 0x09 | Table binding |
| 0x0A | Table descriptor |
| 0x0B | Table element |
| 0x0C | Memory binding |
| 0x0D | Memory descriptor |
| 0x0E | Page table walk |
| 0x0F | Linear memory data in ordinary memory (25c) |
| 0x10 | Execution context descriptor |
| 0x11 | MMIO data access through either physical or linear memory instructions (25c) |
| 0x12 | Implicit PC-relative operand record read (16c) |
| 0x13 | Explicit physical load or store to ordinary memory (13a, 25b) |
| 0x14–0xFF | Reserved for future extensions |

### 09l — Physical access failure reasons (decided)

Choose C. For PHYSICAL_ACCESS_FAULT, encode the reported failure in INFO_1 bits 23–16. Use the most specific reason the platform can reliably identify. A generic bus failure may use BUS_ERROR when hardware provides no finer distinction.

| REASON | Name | Meaning |
| --- | --- | --- |
| 0x00 | UNKNOWN | Unclassified failure |
| 0x01 | UNMAPPED | No physical resource at the address, including addresses outside the implemented windows (22c) |
| 0x02 | ACCESS_DENIED | Physical protection rejected the access |
| 0x03 | BUS_ERROR | Generic interconnect or transaction failure |
| 0x04 | TIMEOUT | Transaction failed to complete in time |
| 0x05 | UNSUPPORTED_WIDTH | Target does not support the requested width |
| 0x06 | UNSUPPORTED_ALIGNMENT | Target requires different alignment |
| 0x07 | UNSUPPORTED_OPERATION | Target does not support the requested operation |
| 0x08 | MEMORY_ERROR | Uncorrectable memory integrity failure |
| 0x09 | DEVICE_ERROR | Device reported an internal failure |
| 0x0A | RESOURCE_UNAVAILABLE | Target is temporarily unavailable |
| 0x0B–0x7F | Reserved | Future architectural extensions |
| 0x80–0xFF | Platform-defined | Platform-specific extensions |

The reason alone does not establish whether an instruction is safe to retry. A timed-out device write may already have taken effect.

### 09m — Physical fault restartability (decided)

Choose B. For PHYSICAL_ACCESS_FAULT, set INFO_1 bit 6 only when hardware guarantees that execution can safely resume at the saved faulting PC using the saved architectural state, including any committed bulk memory progress (13w). For a translated stack sequence, retry begins at the faulting native instruction (20b). Account for architectural state, memory and externally visible device effects across all constituent transactions, including those completed before the failure.

Clear bit 6 whenever safety is uncertain. Zero gives no retry guarantee and does not establish whether any effect occurred. A safe retry may still fault again.

### 09n — Physical transfer width encoding (decided)

Choose B. For PHYSICAL_ACCESS_FAULT, INFO_1 bits 5–3 encode the width of the failed physical transaction, or the original scalar access width when rejected before issue (25e). Codes 000 through 110 give the base-2 logarithm of the width in bytes.

| Bits 5–3 | Physical transfer width |
| --- | --- |
| `000` | 1 byte |
| `001` | 2 bytes |
| `010` | 4 bytes |
| `011` | 8 bytes |
| `100` | 16 bytes |
| `101` | 32 bytes |
| `110` | 64 bytes |
| `111` | Other or unknown width |

For an eight-byte load split into two four-byte reads, failure of either read reports 010. The logical access width under 08v remains eight bytes.

### 09o — Physical access flags (decided)

Choose C. For PHYSICAL_ACCESS_FAULT after issue, R and W describe the failed physical transaction. FETCH always implies R. Set ATOMIC when the failed transaction participates in an architectural atomic operation. For scalar or atomic data accesses rejected before issue, use the requested operation's flags (25f). ATOMIC is independent of the saved-state RESTARTABLE guarantee (09m).

| Failed transaction | ATOMIC | FETCH | W | R |
| --- | --- | --- | --- | --- |
| Instruction fetch | 0 | 1 | 0 | 1 |
| PC-relative operand record read | 0 | 0 | 0 | 1 |
| Ordinary read | 0 | 0 | 0 | 1 |
| Ordinary write | 0 | 0 | 1 | 0 |
| Atomic load or read phase of atomic read-modify-write | 1 | 0 | 0 | 1 |
| Atomic store or write phase of atomic read-modify-write | 1 | 0 | 1 | 0 |
| Combined atomic read-modify-write transaction | 1 | 0 | 1 | 1 |

### 09p — Per-context Trap Context Pointer (decided)

Choose B. Hardware saves TCP at offset 0x50 on every context save and restores TCP from that offset on every context load. CONTEXT.SWITCH does both. CONTEXT.RESTORE loads the target TCP without saving the discarded context (09a).

On trap or interrupt entry, the pre-entry TCP selects the current handler descriptor (22i) and is captured with the interrupted context under 08k. Install the handler's TCP with the rest of its state before accepting another event. A subsequent trap uses that new TCP. Resuming the interrupted context restores its original TCP.

### 09q — Nested trap entry termination (decided)

Choose A. TCP = 0 is a valid context setting that disables further trap entry. Hardware must not fetch a handler descriptor at address zero. Software can terminate a chain of nested handlers by setting the last handler's TCP field to zero.

While TCP is zero, maskable interrupts remain pending. Reconsider them when a nonzero TCP is active and interrupt controls permit delivery. A synchronous fault while TCP is zero enters the architectural fatal state (09e) directly, without attempting normal trap entry.

### 09r — Per-context interrupt enablement (decided)

Choose B. STATUS is a 64-bit architectural register saved and restored automatically at descriptor offset 0x58. Bit 0 is IE (interrupt enable). Bit 1 is the hardware-managed IA (asynchronous interrupt active) flag defined in 10s. Bits 63–2 are reserved. Hardware rejects nonzero reserved bits on load and writes them as zero on save (25p).

Maskable interrupt delivery requires IE = 1, IA = 0, a nonzero TCP and an otherwise eligible interrupt. Blocked requests remain pending. Neither IE nor IA blocks synchronous faults (09q). Trap entry takes IE from the handler descriptor and establishes IA under 10s. Restoring the interrupted context reinstates both saved bits.

### 09s — Atomic interrupt enable exchange (decided)

Choose D. IE.EXCHANGE is a system instruction subject to 08b–08e. It takes the requested interrupt enable value from the top 64-bit operand slot, updates STATUS.IE and replaces that same slot with the previous IE as a zero-extended 0 or 1. SP and all other STATUS bits remain unchanged.

The IE update and operand replacement are indivisible with respect to local interrupts. If enabling makes a pending interrupt eligible, the saved context on delivery must reflect the completed exchange. Trusted code can save the result and exchange it back to restore the prior state after a nested critical section.

### 09t — IE.EXCHANGE input interpretation (decided)

Choose B. Test all 64 input bits using the same zero/nonzero convention as JZ and JNZ. Zero clears IE. Any nonzero value, including 0x8000000000000000, sets IE. Return the previous IE as exactly 0 or 1 in the full 64-bit operand slot.

### 09u — Immediate delivery of eligible pending interrupts (decided)

Choose A. At the first architectural instruction boundary after IE.EXCHANGE, CONTEXT.RESTORE, CONTEXT.SWITCH or hardware trap entry completes, take an already recognized, pending and eligible interrupt before executing the next instruction. There is no architectural delay slot. An external halt or an unbypassed execution breakpoint defers interrupt acceptance until resume (23b, 23k).

Save the fully committed state and the PC of the instruction that would execute next. After a context load this is the newly installed context. While an asynchronous handler is active, 10l blocks further asynchronous delivery regardless of IE and TCP. Reevaluate pending interrupts immediately on exit. The rule concerns recognized requests and does not specify external signal detection latency.

At an instruction boundary, an already recognized, pending and eligible interrupt takes priority over a fetch fault for the next instruction (21b).

## 10 — Interrupt delivery and control

### 10a — Hardware interrupt claim and software completion (decided)

Choose C. At interrupt acceptance, hardware claims the selected source and marks it in service before another interrupt can be accepted (09u). The interrupt controller tracks this state per source, independently of software masks. An in-service source is ineligible for redelivery. Other sources may become pending during service. Completion alone does not release the interrupt execution bank (10l).

Software explicitly completes the claimed source to clear its in-service state. Restoring a context does not complete an interrupt. Device acknowledgement and controller completion are separate operations. If a level-triggered source remains asserted at completion, it becomes pending again.

### 10b — Claimed interrupt identification (decided)

Choose B. All controller-delivered interrupts use CAUSE = `0x8000000000000000` (I = 1, CODE = 0x0000 per 08p). INFO_0 carries the source ID captured at hardware claim (10a). INFO_1 is reserved for future metadata and supplied as zero (08n). The handler receives the claimed ID directly, even if pending sources change before it begins executing. Reserve interrupt codes 0x0001–0xFFFF for future use.

### 10c — Interrupt source ID width and numbering (decided)

Choose C. Interrupt source IDs are unsigned 32-bit integers. For an implementation configured with N sources, valid IDs run from 0 through N − 1. Source zero is valid. Deliver the claimed ID in INFO_0 bits 31–0 and clear bits 63–32. The implementation may use a narrower internal representation sufficient for its configured source count.

### 10d — Memory-mapped interrupt completion (decided)

Choose B + C. Expose interrupt completion through a standard trusted system import under 08b–08e. The trusted translator lowers an authorized call to a write of the claimed 32-bit source ID to the interrupt controller's memory-mapped completion register. The controller applies the completion rules in 10a. Device acknowledgement remains separate.

Defer a dedicated INTERRUPT.COMPLETE instruction. See 10w for completion ordering and 11b for register organization.

### 10e — Invalid interrupt completions (decided)

Choose C. Ignore an invalid completion without raising a fault or changing pending, enabled or in-service state. Set the corresponding sticky flag in the controller's memory-mapped ERROR_STATUS register.

| Bit | Flag | Condition |
| --- | --- | --- |
| 0 | INVALID_SOURCE_ID | The supplied ID is outside the configured source range |
| 1 | SOURCE_NOT_IN_SERVICE | The ID is valid but the source is not in service, including a duplicate completion before another claim |
| 2 | INVALID_RECONFIGURATION | A trigger change was attempted while the source was enabled or in service (10z) |

All three flags are sticky and write-one-to-clear. Writing one clears the selected flag. Writing zero preserves it. Reads and successful operations leave the flags unchanged.

### 10f — Independent pending and in-service bits (decided)

Choose B. Each source has independent PENDING and IN_SERVICE bits. A hardware claim clears PENDING and sets IN_SERVICE. For an edge-triggered source, a new edge during service sets PENDING again. Further edges coalesce into that single pending request.

Valid completion clears IN_SERVICE and preserves any pending edge. The controller may deliver the pending request once the source is eligible again. A level-triggered source still follows the reassertion rule in 10a.

### 10g — Per-source delivery masking (decided)

Choose A. Each source has an ENABLE bit that gates delivery only. Changing ENABLE preserves PENDING and IN_SERVICE. While masked, events still update PENDING under 10a and 10f. Multiple edges coalesce into one pending request.

The controller's basic eligibility test is `ENABLE && PENDING && !IN_SERVICE`. Re-enabling a source makes an existing pending request eligible as soon as the other delivery conditions permit (09r, 09u).

### 10h — Software control of pending interrupts (decided)

Choose C. Authorized system software writes one to the PENDING bit in a source's SET or CLEAR register (11b) to set or clear its pending request respectively. Writing zero has no effect. The PENDING bit alone never changes ENABLE or IN_SERVICE.

Setting an already pending source coalesces with the existing request. A hardware event arriving simultaneously with a software clear wins and leaves the request pending. Clearing a pending bit neither acknowledges the device nor completes an in-service interrupt. A level that remains asserted continues to request service under 10a.

### 10i — Interrupt arbitration (decided)

Choose D. Each source has a programmable priority. At interrupt acceptance, the controller selects the highest priority among eligible sources and claims one source at that priority. Resolve ties by round-robin rotation among eligible peers. Advance the rotation on a successful claim.

Round-robin fairness applies within a priority level. Continuous higher-priority traffic can delay lower-priority sources indefinitely. Arbitration selects among eligible sources. See 10l for the initial non-nesting rule.

### 10j — Configurable interrupt priority width (decided)

Choose E. Each source exposes an 8-bit unsigned priority field. The implementation parameter INTERRUPT_PRIORITY_BITS (N, 1–8) selects the N most significant bits, giving 2^N levels. Unimplemented low bits ignore writes and read as zero. Arbitration compares the implemented values, so priorities that differ only in discarded bits tie under 10i.

The initial controller implements bits 7–5 (N = 3). Its eight readback values are 0x00, 0x20, 0x40, 0x60, 0x80, 0xA0, 0xC0 and 0xE0.

### 10k — Interrupt priority ordering (decided)

Choose A. Higher unsigned values indicate higher priority. Zero is the lowest valid priority and never disables a source. ENABLE controls per-source masking (10g). Writing 0xFF selects the highest implemented priority, which reads back as 0xE0 on the initial three-bit controller (10j).

### 10l — Banked interrupt execution and lazy context saving (decided)

Choose B. Provide one dedicated, transparent asynchronous interrupt execution bank per core. Freeze the interrupted execution state, preserving both stacks (20a). Initialize the interrupt bank from the TCP-selected context and supply the usual four arguments. Keep the universal descriptor format and the single software dispatch entry point.

When CONTEXT.RESTORE resumes the interrupted context while the frozen bank is authoritative, hardware can reactivate that bank without a descriptor round trip. Before exporting a suspended context or reusing its bank for another thread, ensure the saved descriptor and both stacks are current (10m). Preserve any authorized handler edits on resumption.

Initially allow only one active asynchronous handler per core. Further asynchronous interrupts remain pending even if IE is set or the claimed source has been completed. Synchronous traps still follow the handler's TCP and 09q, preserving the frozen thread throughout fault handling. Defer priority-based preemption and programmable thresholds. Reconsider eligible pending interrupts at handler exit under 09u.

### 10m — Explicit materialization of a lazily saved context (decided)

Choose B. CONTEXT.SAVE is an idempotent system instruction. Trusted software must materialize a lazily saved context before inspecting or modifying its memory image. Hardware writes the frozen execution state to the universal descriptor at the captured interrupted CCP (08k) and makes all live operands, locals and call frames available in memory (20a). Execution continues in the handler.

On successful completion, memory becomes authoritative for that saved context. Repeating CONTEXT.SAVE for the same suspension is a no-op, preserving any software edits. CONTEXT.RESTORE must use the current memory image once materialized. A handler returning directly to the frozen context can omit CONTEXT.SAVE.

### 10n — Explicit save before switching away (decided)

Choose B. Before CONTEXT.RESTORE or CONTEXT.SWITCH can replace an authoritative frozen context with a different thread, trusted software must successfully execute CONTEXT.SAVE (10m). Hardware must trap on violation before consuming the target operand, committing a switch save or overwriting the frozen bank. Preserve the faulting PC and frozen state. Defer dedicated discard support.

Only CONTEXT.RESTORE can directly resume the authoritative frozen thread without a save (10r). CONTEXT.SWITCH targeting that thread requires a successful CONTEXT.SAVE first (25t). Synchronous fault handling and return to the interrupted handler may proceed while the frozen bank remains intact (10l). Trap delivery follows 09e and 09q, including the fatal-state rule when TCP is zero.

### 10o — Missing context save trap (decided)

Choose B. A violation of 10n raises the synchronous CONTEXT_SAVE_REQUIRED trap using the standard interface (08n). Apply 25t–25u to determine when to perform this check.

| Argument | Value |
| --- | --- |
| INTERRUPTED_CCP | Saved context address of the handler that attempted the transfer |
| CAUSE | 0x0051 (CONTEXT_SAVE_REQUIRED) |
| INFO_0 | Frozen thread's context descriptor address |
| INFO_1 | Requested target descriptor address |

Preserve the faulting PC and target operand as specified in 10n. After successful CONTEXT.SAVE, recovery software can restore INTERRUPTED_CCP to retry the faulting instruction. If TCP is zero, apply 09q.

### 10p — Operand-free CONTEXT.SAVE (decided)

Choose A. CONTEXT.SAVE takes no operands, produces no result and leaves SP unchanged. It implicitly selects the current core's frozen context and uses the CCP captured at interrupt entry, even when invoked by a synchronous recovery handler. It does not save the currently executing handler.

If no frozen context exists or the current suspension has already been materialized, the instruction performs no save and leaves memory unchanged. Otherwise it materializes the frozen state under 10m.

### 10q — Failure during explicit context materialization (decided)

Choose B. Keep the complete frozen execution state authoritative until all required descriptor writes and required spills from both stacks succeed. On failure, retain the frozen state and raise PHYSICAL_ACCESS_FAULT (0x0060) with the saved PC pointing to CONTEXT.SAVE. Report the failed physical transaction per 09j–09o. Retry only when RESTARTABLE permits it (09m). If trap delivery fails or TCP is zero, apply 09e and 09q.

Completed writes need no rollback. The incomplete memory image must not be used for restoration or export. Direct resumption from the authoritative frozen bank remains possible under 10l. Only successful materialization transfers authority to memory (10m). Apply 25y if multiple issued writes fail.

### 10r — Automatic frozen-CCP matching on restore (decided)

Choose A. CONTEXT.RESTORE checks target address alignment, then compares the target with the captured CCP of the current core's authoritative frozen bank before reading or validating any descriptor in memory. On a match, use the frozen state for 09d and reactivate the bank directly. This also applies after a failed save (10q). No dedicated CONTEXT.RESUME instruction is needed.

Once materialized, restore from the validated memory image even if the address matches the former frozen CCP. While the frozen bank remains authoritative, returning from a synchronous fault to the suspended interrupt handler must preserve that bank. Switching to another thread requires 10n–10o.

Every CPU reset invalidates the frozen context and its captured CCP (25j). A subsequent restore cannot match a pre-reset frozen bank.

### 10s — Hardware-managed interrupt-active flag (decided)

Choose A. Hardware sets STATUS.IA (bit 1) on asynchronous interrupt entry. Synchronous trap entry inherits the interrupted IA, overriding the handler template's IA in both cases. Save the outgoing IA before establishing the incoming value. CONTEXT.RESTORE and CONTEXT.SWITCH restore the selected context's saved IA. IE.EXCHANGE and controller completion leave IA unchanged.

IA remains set throughout synchronous fault handling inside an interrupt handler. Returning to the suspended handler preserves the frozen thread. Resuming a normal thread restores IA = 0 and triggers the eligibility check in 09u. IA describes execution state independently of whether the frozen context has been materialized.

### 10t — Hardware validation of IA transitions (decided)

Choose B. Only hardware acceptance of an asynchronous interrupt may change IA from 0 to 1. Before committing CONTEXT.RESTORE or CONTEXT.SWITCH, hardware rejects that transition with INVALID_CONTEXT (0x0050), target descriptor address in INFO_0 and reason 0x0A in INFO_1, subject to 09h. Synchronous trap entry inherits IA regardless of the template bit (10s).

Explicit transitions 0 → 0 and 1 → 1 preserve the execution mode. A 1 → 0 transition exits interrupt execution subject to the frozen-context rules in 10n–10r. Once IA clears, software cannot resume a suspended IA = 1 handler through an explicit context load from normal execution.

### 10u — Interrupt completion independent of handler exit (decided)

Choose B. A handler may complete its claim before exit or delegate completion to an authorized worker thread through 10d. Clearing IA on handler exit leaves IN_SERVICE unchanged. Completing a claim leaves IA unchanged. Software is responsible for eventual completion.

While completion is deferred, the claimed source remains ineligible for redelivery. New edges coalesce under 10f. Other eligible sources may be delivered once IA clears. At completion, pending edges and still-asserted levels follow 10a and 10f.

### 10v — Source-ID-only completion (decided)

Choose A. The controller accepts completion for a valid 32-bit source ID currently in service. Trusted software must complete each claim exactly once and prevent stale requests from reaching the controller, including after delegation to a worker. Hardware tracks no claim generation. INFO_1 remains reserved and zero (10b).

A duplicate before a new claim sets SOURCE_NOT_IN_SERVICE (10e). Once the same source is claimed again, a stale completion carrying its ID would complete the new claim.

### 10w — Ordered interrupt completion (decided)

Choose C. The trusted completion import (10d) guarantees that preceding device acknowledgement writes reach their target devices before the controller observes the completion write. The synchronization mechanism is implementation-defined. The guarantee also applies to deferred completion (10u). If acknowledgement and completion occur in different execution contexts, their handoff must preserve this ordering.

Device acknowledgement and controller completion remain separate. An acknowledgement write reaching a device does not guarantee immediate interrupt-line deassertion. Drivers must account for device-specific latency. A level still asserted at completion follows 10a. The standardized timer has an additional hardware synchronization guarantee (12n).

### 10x — Interrupt trigger configuration (decided)

Choose C. The implementation configures each source as fixed level, fixed edge or software-selectable between level and edge. All sources expose the same memory-mapped trigger mode interface. Reads return the effective mode. Writes select the mode on programmable sources and have no effect on fixed sources.

### 10y — Interrupt polarity and edge selection (decided)

Choose B. Each source has a MODE bit and a POLARITY bit. The implementation may fix polarity or make it software-programmable independently of MODE. Both fields follow the memory-mapped read and write rules in 10x.

| MODE | POLARITY | Trigger |
| --- | --- | --- |
| 0 | 0 | Active-high level |
| 0 | 1 | Active-low level |
| 1 | 0 | Rising edge |
| 1 | 1 | Falling edge |

Peripherals handle both-edge detection when needed.

### 10z — Trigger reconfiguration (decided)

Choose C. A source's programmable MODE or POLARITY may change only when ENABLE = 0 and IN_SERVICE = 0. Otherwise ignore the requested change for that source, preserve its state and set ERROR_STATUS.INVALID_RECONFIGURATION (bit 2, W1C per 10e). Ignore fixed fields per 10x–10y. A write that leaves the effective configuration unchanged has no effect.

Preserve existing pending requests on an accepted change. In edge mode, initialize the detector from the current signal level so the change itself creates no edge. In level mode, immediately evaluate the signal against the new polarity and set PENDING if asserted. Masked sources continue to capture events (10g).

## 11 — Interrupt controller programming interface

### 11a — Controller reset state (decided)

Choose B. On the first single-core implementation, every CPU reset resets the interrupt controller (25h). Reset every source's ENABLE, PENDING, IN_SERVICE and PRIORITY to zero. Clear ERROR_STATUS. Start round-robin arbitration at source ID zero for ties among eligible sources. The platform defines MODE and POLARITY defaults for each source according to its wiring.

On reset release, initialize edge detection from the current input level without generating synthetic edges. Asserted level-triggered sources become pending even while disabled (10g). Controller reset does not prescribe the CPU's boot value for STATUS.IE.

### 11b — Controller register organization (decided)

Choose A. Each interrupt source has a uniform 16-byte memory-mapped block at `SOURCE_BASE + (source_id << 4)`, computed using 64-bit address arithmetic. Each register is 32 bits wide.

| Offset | Register | Access | Purpose |
| --- | --- | --- | --- |
| 0x0 | CONFIG | Read/write | Priority, trigger mode and polarity |
| 0x4 | STATUS | Read-only | ENABLE, PENDING and IN_SERVICE |
| 0x8 | SET | Write-only, write one to set | ENABLE and PENDING |
| 0xC | CLEAR | Write-only, write one to clear | ENABLE and PENDING |

Controller-wide registers expose capabilities, interrupt completion and error status. Only hardware claim and controller-wide completion change IN_SERVICE during normal operation. Defer bulk bitmap interfaces.

### 11c — Per-source register fields (decided)

Choose A. Pack priority and trigger settings into the low ten bits of CONFIG. Bits 10 and 11 report trigger capabilities (11d).

| CONFIG bits | Field | Behavior |
| --- | --- | --- |
| 7–0 | PRIORITY | Upper bits implemented per 10j, initially bits 7–5 |
| 8 | MODE | 0 for level, 1 for edge |
| 9 | POLARITY | 0 for active-high or rising, 1 for active-low or falling |
| 10 | MODE_PROGRAMMABLE | Read-only, 1 if MODE is programmable |
| 11 | POLARITY_PROGRAMMABLE | Read-only, 1 if POLARITY is programmable |
| 31–12 | Reserved | |

Software may update PRIORITY while enabled or in service if the effective MODE and POLARITY remain unchanged. Fixed trigger fields ignore writes (10x–10y). Apply 10z to changes in effective trigger configuration.

| Bit | STATUS (read-only) | SET (write one) | CLEAR (write one) |
| --- | --- | --- | --- |
| 0 | ENABLE | Enable delivery | Disable delivery |
| 1 | PENDING | Set pending | Clear pending |
| 2 | IN_SERVICE | Reserved | Reserved |
| 31–3 | Reserved | Reserved | Reserved |

Writing zero to a SET or CLEAR bit has no effect. Pending updates follow 10h. On permitted accesses (11h), reserved bits read as zero and ignore writes.

### 11d — Trigger capability discovery (decided)

Choose B. CONFIG bits 10 and 11 independently report whether the source supports software changes to MODE and POLARITY, respectively. Zero indicates a fixed field. Both bits are implementation constants, unaffected by writes or reset. They report capability even when ENABLE or IN_SERVICE temporarily prevents reconfiguration (10z).

### 11e — Controller-wide capability discovery (decided)

Choose A. Expose two read-only 32-bit controller-wide registers.

| Register | Bits | Meaning |
| --- | --- | --- |
| MAX_SOURCE_ID | 31–0 | Highest valid source ID, inclusive (10c) |
| CAPABILITIES | 3–0 | Number of implemented priority bits, 1–8, initially 3 (10j) |
| CAPABILITIES | 31–4 | Reserved, read as zero |

Software computes the source count as `u64(MAX_SOURCE_ID) + 1`. Zero denotes one source and 0xFFFFFFFF denotes 2^32 sources.

### 11f — Controller register offsets (decided)

Choose D. Align CONTROLLER_BASE to 64 KiB. The first 64 KiB page contains controller-wide registers. All offsets below are in bytes relative to CONTROLLER_BASE.

| Offset | Register or region | Access |
| --- | --- | --- |
| 0x0000 | MAX_SOURCE_ID | Read-only |
| 0x0004 | CAPABILITIES | Read-only |
| 0x0008 | COMPLETE | Write-only |
| 0x000C | ERROR_STATUS | Read, write one to clear |
| 0x0010–0xFFFF | Reserved | Fault (11i) |
| 0x10000 onward | 16-byte source blocks through MAX_SOURCE_ID | Per 11b–11c |
| Remainder of final source page, if any | Reserved | Fault (11j) |

`SOURCE_BASE = CONTROLLER_BASE + 0x10000`. Compute each block address as `SOURCE_BASE + (u64(source_id) << 4)`. Each full 64 KiB page holds 4,096 source blocks. The controller-wide page and source pages can be mapped independently.

### 11g — Controller MMIO access width and alignment (decided)

Apply the fault priority in 25g across 11g–11i.

Choose A. Every interrupt controller read or write must transfer exactly 32 bits at a physical address divisible by four. Validate the original access before any register side effects. Never split or widen an invalid access into valid controller transactions, even when the controller is mapped into linear memory (05f.3).

Raise PHYSICAL_ACCESS_FAULT (0x0060) for a violation. Use UNSUPPORTED_WIDTH (0x05) for an unsupported width and UNSUPPORTED_ALIGNMENT (0x06) for misalignment per 09l.

### 11h — Controller register access permissions (decided)

Choose A. Writes to MAX_SOURCE_ID, CAPABILITIES or per-source STATUS and reads from COMPLETE, SET or CLEAR raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNSUPPORTED_OPERATION (0x07 per 09l). Reject the access before any controller side effects.

Within a writable register, ignore writes to read-only fields and process writable fields under their normal rules. For example, software can read CONFIG, change PRIORITY and write CONFIG back with both capability bits intact.

### 11i — Reserved controller offsets (decided)

Choose A. Naturally aligned 32-bit reads and writes to reserved register addresses raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNMAPPED (0x01 per 09l) before any controller side effects. This covers offsets 0x0010–0xFFFF in the controller-wide page. Reserved bits within implemented registers retain their field-level behavior (11c, 11e, 11h).

### 11j — End of the controller MMIO region (decided)

Choose A. Reserve whole 64 KiB pages exclusively for the controller. For N sources (11e), the region occupies `64 KiB × (1 + ceil(N / 4096))`, including the controller-wide page. A full final page requires no padding.

Unused source blocks in the final page follow 11i. Naturally aligned 32-bit reads and writes raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNMAPPED (0x01) before any controller side effects.

### 11k — Controller base discovery (decided)

Choose C. The platform assigns a 64 KiB-aligned physical address to CONTROLLER_BASE (11f). The bootloader supplies this 64-bit address to the kernel through the boot information descriptor (14d, 14w). The kernel can then read MAX_SOURCE_ID and CAPABILITIES (11e) and compute the controller region size (11j).

### 11l — Waiting for interrupts (decided)

Choose B. WAIT is a dedicated system instruction available through an authorized system import (08b–08e). It may suspend execution under 11m–11n. It takes no operands, produces no results and leaves the operand stack unchanged. Power management during the wait is implementation-defined.

### 11m — WAIT wake condition (decided)

Choose B. WAIT wakes when any source satisfies `ENABLE && PENDING && !IN_SERVICE` (10g), independently of STATUS.IE, STATUS.IA and TCP. If a source is already eligible when WAIT executes, WAIT completes immediately. Hardware must also detect eligibility arising during the transition into the waiting state.

WAIT itself leaves STATUS and controller state unchanged. Normal delivery rules govern interrupt acceptance and claiming (09u, 10a, 10l). A kernel can clear IE, check the run queue, execute WAIT if the queue is empty and restore IE without losing a wakeup from an interrupt that became eligible between the check and WAIT.

### 11n — Spurious WAIT wakeups (decided)

Choose B. WAIT may complete normally at any time, even if no interrupt source became eligible. The initial implementation may execute WAIT as a no-op. Any implementation that suspends execution must honor the wake guarantee in 11m.

Software must recheck its work condition after waking. Completion of WAIT provides no evidence that an interrupt occurred.

## 12 — Timers and timekeeping

### 12a — Kernel timer interface (decided)

Choose B. The platform provides a hardware timer with a standardized memory-mapped interface. The kernel reads the time counter and programs timer interrupts through MMIO. The timer signals an interrupt controller source, so normal interrupt delivery and WAIT wake rules apply (10a, 11m). Defer a dedicated TIME.READ instruction.

### 12b — Programming timer deadlines (decided)

Choose A. A free-running COUNTER increments independently of deadline programming. Software writes an absolute tick value to COMPARE. While armed (12f), the deadline condition is `COUNTER >= COMPARE`, so a deadline that has already passed is immediately due.

Software can request a relative delay by adding ticks to the current counter value. For periodic scheduling, advancing the previous deadline by one period avoids accumulating handler latency.

### 12c — Timer counter and comparator width (decided)

Choose C. Implement COUNTER (read-only) and COMPARE (read/write) as unsigned 64-bit registers from day one. Compare all 64 bits using unsigned ordering for the deadline condition in 12b.

### 12d — Timer MMIO access width and atomicity (decided)

Apply the fault priority in 25g to these checks and the reserved offsets in 12j.

Choose A. COUNTER, COMPARE and FREQUENCY_HZ (12i–12j) accept only indivisible 64-bit MMIO accesses at addresses divisible by eight. Each read returns a single coherent snapshot. A COMPARE write replaces the entire deadline in one step. The comparator must never observe a mixture of old and new bits. A narrower interconnect may use multiple internal transfers only if it preserves these guarantees.

Reject invalid accesses before timer side effects. Raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNSUPPORTED_WIDTH (0x05) for other widths, UNSUPPORTED_ALIGNMENT (0x06) for misalignment or UNSUPPORTED_OPERATION (0x07) for a write to COUNTER or FREQUENCY_HZ (09l).

### 12e — Timer interrupt signaling (decided)

Choose A. The timer drives a fixed active-high, level-triggered interrupt source. MODE, POLARITY, MODE_PROGRAMMABLE and POLARITY_PROGRAMMABLE all read as zero (10y, 11d).

An armed timer holds its interrupt line high while `COUNTER >= COMPARE`. Writing a future deadline deasserts the line without a separate timer acknowledgement. Software must still complete the controller claim. If the controller observes the line asserted at completion, the source becomes pending again (10a, 10w).

### 12f — Disarming the timer (decided)

Choose B. Reserve `UINT64_MAX` (0xFFFFFFFFFFFFFFFF) in COMPARE to disarm the timer. Every other value arms it. A single atomic COMPARE write arms, reschedules or disarms the timer. COUNTER continues running independently.

The interrupt line follows `(COMPARE != UINT64_MAX) && (COUNTER >= COMPARE)`. Disarming keeps the line low even when COUNTER reaches UINT64_MAX. It does not complete an outstanding controller claim (12e).

### 12g — Timer reset state (decided)

Choose A. Timer reset sets COUNTER to zero and COMPARE to `UINT64_MAX`, leaving the interrupt line deasserted (12f). COUNTER starts counting immediately upon timer reset release without a software enable step.

System reset includes timer reset (25i). A core-only reset resets the interrupt controller (25h) but leaves COUNTER running and COMPARE unchanged. An armed deadline can therefore become due during a core-only reset.

### 12h — Timer frequency (decided)

Choose E. The platform supplies a fixed timer frequency expressed in positive integer hertz. COUNTER advances at this rate throughout operation, including during WAIT and across CPU execution frequency changes. The kernel must be able to discover the frequency (12i).

The initial implementation targets 10 MHz (100 ns per tick). Other platforms may choose a different fixed rate.

### 12i — Timer frequency discovery (decided)

Choose B. The kernel reads FREQUENCY_HZ at byte offset 0x10 from the timer MMIO base. This read-only unsigned 64-bit register reports the fixed COUNTER tick rate in hertz (12h). A timer running at the initial 10 MHz target returns 10,000,000.

| Byte offset | Register | Width | Access |
| --- | --- | --- | --- |
| 0x00 | COUNTER | 64 bits | Read-only |
| 0x08 | COMPARE | 64 bits | Read/write |
| 0x10 | FREQUENCY_HZ | 64 bits | Read-only |

### 12j — Timer MMIO region (decided)

Choose D. Reserve one dedicated 64 KiB physical page at a 64 KiB-aligned TIMER_BASE. The three registers occupy byte offsets 0x0000–0x0017 (12i). Apply the width, alignment and permission checks in 12d to the original access.

Reserve offsets 0x0018–0xFFFF. Naturally aligned 64-bit reads and writes to this range raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNMAPPED (0x01 per 09l) before any timer side effects.

### 12k — Timer discovery (decided)

Choose B. The platform assigns both values. The bootloader supplies them to the kernel through the boot information descriptor alongside CONTROLLER_BASE (11k).

| Field | Type | Meaning |
| --- | --- | --- |
| TIMER_BASE | u64 | 64 KiB-aligned physical base address of the timer page (12j) |
| TIMER_INTERRUPT_ID | u32 | Fixed active-high, level-triggered source connected to the timer (12e), in the inclusive range 0 through MAX_SOURCE_ID (11e) |

The kernel reads the timer frequency from FREQUENCY_HZ (12i). See 14w for the boot descriptor field offsets.

### 12l — Hardware deadline capacity (decided)

Choose D. The initial single-core platform implements one hardware deadline comparator using the three-register interface in 12i. The kernel can multiplex software deadlines by programming the earliest outstanding deadline into COMPARE.

For multicore support, plan one shared COUNTER and an independent comparator per core so each core can schedule its own wakeups. Defer per-core register layout, discovery and interrupt routing to the multicore design.

### 12m — Timer counter rollover (decided)

Choose A. COUNTER increments modulo 2^64, wrapping from `UINT64_MAX` to zero on the next tick. Rollover leaves COMPARE unchanged and generates no overflow flag, trap or special interrupt.

The unsigned comparison in 12f continues across rollover. At COUNTER = 0, the timer line is high only for COMPARE = 0. Software must account for rollover when scheduling a deadline beyond the current counter cycle.

### 12n — Timer interrupt deassertion and completion (decided)

Choose B. Before completion of a timer claim takes effect, hardware must ensure the controller evaluates the timer signal using the latest COMPARE write ordered before that completion under 10w. The synchronization mechanism is implementation-defined. Software needs no additional fence or readback.

A stale assertion from the previous deadline must not cause redelivery after rearming or disarming. If the new deadline is already due at completion, the source becomes pending again under 10a. This guarantee also applies to deferred completion (10u).

## 13 — Device access

### 13a — Kernel MMIO access (decided)

Choose C. Trusted components use dedicated physical load and store instructions through authorized system imports (08b–08e). These instructions take physical addresses and bypass linear memory translation. Drivers can use ordinary WASM loads and stores through linear memories that software maps to device registers. The normal bounds, permissions and address translation rules apply to these mappings. Software manages device assignment and mapping lifetime. No MMIO-specific memory descriptor fields or driver instructions are required.

The physical memory subsystem identifies devices by physical address and enforces the same device rules through both paths and all aliases. Preserve the original access width and alignment for device validation before applying any RAM access transformations such as splitting (05f.3, 11g, 12d). The trusted translator and hardware must preserve observable device accesses and their side effects.

For a failed data access to MMIO, report SOURCE `0x11` through either path. For ordinary memory, report `0x13` for a dedicated physical load or store and `0x0F` for a linear memory data access (09k, 25b–25c).

### 13b — Physical load and store widths (decided)

Choose B. Dedicated physical loads and stores support 8, 16, 32 and 64-bit transfers at 64-bit physical byte addresses. Loads return one 64-bit operand slot, zero-extending narrower values. Stores write only the low bits of the value corresponding to the transfer width. A 64-bit transfer preserves all bits.

Device width restrictions still apply (13a). For example, the interrupt controller accepts only 32-bit accesses (11g) and the timer accepts only 64-bit accesses (12d).

### 13c — Physical access alignment (decided)

Choose B. Dedicated physical loads and stores to ordinary RAM support any byte alignment. Validate the entire physical address range before issuing any part of a split transfer. Reject a scalar transfer spanning ordinary memory and MMIO before issuing either portion under 25d.

The load/store unit may split RAM accesses as in 05f.3. Ordinary split transfers have no atomicity guarantee. If a constituent transaction fails, apply 09m to the saved state, accounting for any completed transfers.

For MMIO, enforce the target device's alignment requirements on the original access (13a). Raise PHYSICAL_ACCESS_FAULT with reason UNSUPPORTED_ALIGNMENT (0x06) for invalid alignment. Never split a misaligned request to bypass a device restriction.

### 13d — Architectural byte order (decided)

Choose A. Use little-endian byte order throughout the architecture. The least significant byte of each multibyte value occupies the lowest address. This applies to physical and linear memory accesses, MMIO registers, operand and call stacks, execution contexts, page tables and resource descriptors. Both access paths in 13a interpret the same bytes identically.

Software or a peripheral adapter handles conversion for external big-endian data. Defer dedicated byte-swapping instructions.

### 13e — MMIO ordering within a core (decided)

Choose A. Devices must observe all MMIO reads and writes from a given core in program order, including accesses to different peripherals and any mix of dedicated physical instructions and mapped linear memory accesses (13a). Hardware may buffer transactions only if it preserves this observable order and the completion rule in 21d. Software needs no fence between MMIO accesses on the same core.

Ordering device accesses does not guarantee that a peripheral has finished the work triggered by a write. The interrupt completion rules in 10w and the timer synchronization guarantee in 12n still apply.

### 13f — Ordering between RAM and MMIO (decided)

Choose A. Each core preserves observable program order between every ordinary RAM access and every MMIO access in both directions. Earlier RAM reads and writes stay before the MMIO access, and later RAM reads and writes stay after it. This applies to both MMIO paths in 13a. Software needs no explicit fence for this ordering.

This rule leaves ordering between cores and DMA cache coherence separate. A non-coherent device may still require cache maintenance or uncached buffers.

### 13g — DMA buffer coherence (decided)

Choose D. Start with uncached RAM for DMA buffers. On a core without a data cache, ordinary device-accessible RAM suffices. When data caching is introduced, allocate buffers for non-coherent devices from uncached physical regions. The physical memory subsystem enforces consistent cacheability across all aliases, including mapped linear memories (13a). No WASM memory descriptor changes are required.

Trusted platform software controls which devices may write to which physical ranges (22b). Apply 25n to pre-reset DMA activity. Add explicit cache maintenance for cached DMA buffers when needed. Leave hardware-coherent DMA as a future extension. The decision to add a dedicated DMA controller remains separate.

### 13h — Physical memory attribute discovery (decided)

Choose D. Initially, the platform defines physical memory regions and their attributes, including cacheability. The boot information descriptor supplies the kernel with a physical memory map reporting the attributes enforced by the physical memory subsystem (13a, 13g). Defer programmable physical memory attributes to a future extension.

Cacheability alone does not establish whether a given device can reach a region for DMA.

### 13i — Physical memory region granularity (decided)

Each MMIO peripheral occupies one or more dedicated, 64 KiB-aligned physical pages. Reserve every such page exclusively for that peripheral, including unused offsets. This allows independent mapping and isolation under the existing linear memory binding and page table permissions. The interrupt controller and timer follow this rule (11j, 12j).

All other physical memory region granularity remains implementation-defined. The physical address decoder determines access behavior for each region. No additional physical permission layer is required.

### 13j — Accesses spanning MMIO devices (decided)

Choose A. For both access paths in 13a, reject a single access spanning distinct MMIO peripherals with PHYSICAL_ACCESS_FAULT (0x0060), reason UNSUPPORTED_OPERATION (0x07 per 09l), before either peripheral experiences any side effects. Never split the access between devices. Crossing a page boundary within one peripheral remains subject to that peripheral's access rules.

### 13k — Atomic read-modify-write operations on MMIO (decided)

Choose A. Prohibit all atomic read-modify-write operations on MMIO, including exchange and compare-and-exchange. Preserve the linear memory checks in 08w. Once the target resolves to MMIO, raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNSUPPORTED_OPERATION (0x07 per 09l) before issuing any device read or write. Never emulate the operation with separate device accesses.

Ordinary indivisible transfers such as timer reads and writes (12d) and ordinary writes to peripheral SET and CLEAR registers (11b) remain valid.

### 13l — Atomic loads and stores on MMIO (decided)

Choose A. Prohibit explicit WASM atomic loads and stores of every width on MMIO. Preserve the linear memory trap priority in 08w. Once the target resolves to MMIO, raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNSUPPORTED_OPERATION (0x07 per 09l) before issuing a device transaction. Do not lower an explicit atomic access to an ordinary MMIO access.

Ordinary loads and stores retain device-defined indivisibility guarantees, including the timer's aligned 64-bit transfers (12d).

### 13m — Bulk memory operations on MMIO (decided)

Choose A. Prohibit MMIO in either range of memory.copy and in the destination range of memory.fill or memory.init. If any byte of an applicable range resolves to MMIO, raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNSUPPORTED_OPERATION (0x07 per 09l) before issuing any device access. Preserve the full-range checks in 03d. A zero-length operation touches no device bytes and still follows normal bounds checks.

Apply this rule to software emulation and future bulk hardware. Ordinary uncached RAM remains eligible. Defer specialized device memory support.

### 13n — Physical address space partitioning (decided)

Choose C. Physical address bit 63 selects the address space for both access paths in 13a.

| Bit 63 | Inclusive physical address range | Class |
| --- | --- | --- |
| 0 | `0x0000000000000000–0x7FFFFFFFFFFFFFFF` | Ordinary memory, including RAM and ROM |
| 1 | `0x8000000000000000–0xFFFFFFFFFFFFFFFF` | MMIO |

The selector applies to the final physical address. WASM linear addresses retain their full width. The existing 48-bit frame fields preserve physical bit 63 as frame bit 47. The boot descriptor supplies CONTROLLER_BASE and TIMER_BASE with bit 63 set (11k, 12k). Section 22c defines the implemented window within each half. Each window may contain unmapped addresses. The selector alone establishes neither validity nor access permissions.

Check for physical address overflow and classify each bulk transfer chunk under 13m–13p. For paged ranges, the first and last physical addresses alone cannot rule out an intervening MMIO mapping.

### 13o — Mixing ordinary memory and MMIO in a linear memory (decided)

Choose A. A single WASM linear memory may map both ordinary memory and MMIO pages. Determine access behavior from bit 63 of each translated physical address (13n). No memory-wide classification or additional descriptor field is required.

For a scalar load or store, check all touched pages before issuing any data access. If the resolved range includes both ordinary memory and MMIO, reject the entire access under 25d. The following progressive rules apply to bulk operations.

Software emulation and future hardware must validate the complete logical ranges before writing (03d). Then translate and check the source and destination mappings and permissions needed for each chunk before transferring it. Reject MMIO under 13m without issuing a device access. A later page fault, physical fault or MMIO violation may leave earlier RAM writes visible.

### 13p — Progressive bulk execution and resumption (decided)

Use progressive execution for memory.copy, memory.fill and memory.init. Preserve committed progress across interrupts and faults. On resumption after an interrupt or recoverable fault, continue at the first unfinished portion in the correct transfer direction. Never replay completed writes, including during overlapping copies.

Check remaining accesses against current translations under the normal TLB rules (06q). No operation-wide mapping pinning is required. Preserving progress does not make every physical failure safe to retry. The RESTARTABLE guarantee in 09m still applies.

### 13q — Bulk progress storage (decided)

Choose A. Reuse the instruction's three operand slots to describe the remaining work. The length slot holds the remaining byte count. The other slots describe the unfinished destination and source ranges for memory.copy and memory.init. For memory.fill, preserve the fill value and update the destination and remaining length.

On interruption or fault before completion, preserve the updated operands as part of the execution context, keep SP unchanged and save the PC of the bulk instruction. Internal counters may track progress provided the saved state reflects committed work (13p). Consume the three operands and advance the PC only on successful completion. No dedicated architectural progress register or additional context descriptor field is needed for the byte count.

### 13r — Overlapping copy direction on resumption (decided)

Choose A. Recompute memory.copy direction from the remaining operands on entry and resumption. For the same underlying linear memory, copy backward when the unsigned destination offset exceeds the source offset and forward otherwise. Compare authoritative descriptor pointers with binding tags removed so different indices for the same memory are recognized. For distinct descriptors, hardware may copy forward without checking physical overlap (13aa).

Let D, S and N be the remaining destination base, source base and byte count. For a chunk of K bytes (0 < K ≤ N), preserve overlap-safe ordering within the chunk.

| Direction | First byte of source range | First byte of destination range | Remaining operands after commit |
| --- | --- | --- | --- |
| Forward | S | D | D + K, S + K, N − K |
| Backward | S + (N − K) | D + (N − K) | D, S, N − K |

Consume the operands on the final commit (13q). No direction flag is needed.

### 13s — Bulk instruction re-entry (decided)

Choose A. After an interrupt or recoverable fault, re-execute the same bulk instruction at the saved PC using the remaining operands (13q). Repeat the complete logical bounds checks for the remaining ranges before any further destination write. Recompute copy direction where applicable (13r) and continue progressive physical validation (13o–13p). A failed re-entry check leaves previously committed work intact.

Initial execution and re-entry use the same path. No resume flag, separate opcode or additional execution context field is required.

### 13t — Interrupt opportunities during bulk execution (decided)

Choose D. For memory.copy, memory.fill and memory.init, provide an interrupt opportunity after at most 256 destination bytes from entry or resumption and between subsequent opportunities. Count each copied byte once, regardless of direction or physical bus traffic. Instruction completion is itself an opportunity. The initial implementation checks after every completed transfer iteration. Later implementations may choose any interval within the limit.

At each opportunity, honor external halt requests (23b) and pending hardware bulk watchpoint matches (23u) before accepting a recognized, eligible interrupt (09u, 10l). Preserve committed progress under 13q–13s if work remains. Software emulation must also provide these opportunities when delivery is enabled. The limit measures transferred bytes. Elapsed time through a stall follows 21c.

### 13u — Bulk transfers at page boundaries (decided)

Choose A. Commit progress and provide an interrupt opportunity before crossing any source or destination 64 KiB page boundary, even when fewer than 256 bytes have been transferred. A single checkpoint covers coincident boundaries. Apply this rule to software emulation and hardware under 13t.

For a nonempty remaining range with base A and length N, the forward page limit is `65536 - (A & 0xFFFF)`. For backward copies use `1 + ((A + (N - 1)) & 0xFFFF)`, counting from the last remaining byte. A page-aligned exclusive end thus allows a full page before the preceding boundary.

Limit each chunk to the minimum of N, the remaining 13t interrupt budget and both applicable page limits. Omit the source limit for memory.fill. At the final checkpoint use normal instruction completion (13q).

### 13v — Physical faults within a bulk chunk (decided)

Choose C. Track precise transfer-level progress with transparent internal counters. Advance progress in copy order for each confirmed destination write, including writes within a partially completed chunk. A source read alone does not advance progress.

At required checkpoints, interrupts and faults, make the remaining operand slots reflect all confirmed progress (13q–13u). On success, consume the operands normally. The counters add no architectural registers or context fields. If the effects of a failed transfer are uncertain, clear RESTARTABLE under 09m.

### 13w — Restartability after partial bulk progress (decided)

Choose B. Evaluate RESTARTABLE relative to the saved architectural state (09m). Confirmed writes reflected in the remaining operands stay committed and are skipped on re-entry. Set the bit when the remaining work can safely resume. Clear it if any unrecorded or uncertain effect prevents that guarantee. No separate RESUMABLE flag is needed.

### 13x — Source and destination fault priority (decided)

Choose A. For memory.copy, apply the validation stages in 08w in order. Within each stage report a source failure before a destination failure, including on backward copies and when both operands refer to the same memory. The order is address overflow, logical bounds, binding permissions, then page validation for the current chunk. Hardware may check in parallel. Software emulation must report the same fault.

For example, a destination bounds violation precedes a source permission failure. If both current pages are unmapped, report the source page fault.

### 13y — Zero-length bulk operations (decided)

Choose A. For zero-length memory.copy, memory.fill and memory.init, validate only the applicable logical endpoints. Each offset must be at most the length of its memory or data segment. Equality is valid. Check both endpoints for memory.copy and memory.init, including the data segment source for memory.init. For memory.fill check only the destination. Apply 13x to competing memory.copy failures.

After successful endpoint validation, consume the operands and advance the PC. Skip binding permission checks, translation, page walks and physical classification of the empty ranges. Issue no data or device access for those ranges. Software emulation and hardware follow the same rule.

### 13z — Identical source and destination ranges (decided)

Choose A. Execute a nonempty memory.copy with identical source and destination ranges as an ordinary forward copy (13r), including when different bindings identify the same underlying memory. Check each binding independently and preserve normal reads, writes, access tracking, fault priority and progress semantics. Equal offsets do not trigger the zero-length rule in 13y.

### 13aa — Physical aliasing across distinct linear memories (decided)

Choose A. Trusted software manages physical aliases across distinct linear memory descriptors. Hardware performs no physical overlap detection between them. To preserve WASM copy semantics, the kernel or runtime must prevent hazardous aliases or handle affected copies in software using an overlap-safe method. Multiple bindings to one authoritative descriptor retain the direction rules in 13r and independent permission checks.

### 13ab — Physical aliasing within one linear memory (decided)

Choose A. Extend 13aa to physical aliases within a single linear memory. Hardware uses only authoritative memory identity and logical offsets to select the copy direction (13r). It does not compare physical frames for overlap, even when multiple logical pages map to the same frame. Normal translation, permission and MMIO checks still apply to each access.

The kernel or runtime must preserve WASM semantics when it creates such mappings. For example, it can use copy-on-write to separate shared zero pages before a write becomes visible through another logical page.

### 13ac — Runtime wait and notify on MMIO (decided)

Choose A. The runtime or OS must reject memory.atomic.wait32, memory.atomic.wait64 and memory.atomic.notify when the target resolves to MMIO (13n). Preserve the preceding linear memory checks under 08w. Report PHYSICAL_ACCESS_FAULT (0x0060) with reason UNSUPPORTED_OPERATION (0x07) before accessing the device or modifying any wait queue. This rule leaves the CPU's WAIT system instruction unchanged (11l–11n).

### 13ad — Dispatching WASM wait and notify (decided)

Choose A. The trusted translator lowers memory.atomic.wait32, memory.atomic.wait64 and memory.atomic.notify to ordinary calls to trusted runtime functions using the existing calling convention (04p). No dedicated native opcodes or dispatch traps are required. The runtime resolves the originating memory binding under 08f, applies 13ac, coordinates wait registration and wakeups, and returns the WASM result through the normal return path.

### 13ae — Wait queue identity (decided)

Choose B + C. The recommended runtime key is `(stable memory identity, effective logical byte offset)`. Resolve different bindings of the same shared memory to one identity. Physical page migration leaves the key unchanged. Distinct memories retain independent keys even if they share physical backing.

An authoritative descriptor can supply the identity if it remains stable and cannot be reused while waiters refer to it. The ISA specifies no wait queue representation or additional hardware state.

### 13af — Preventing lost wakeups (decided)

Choose B + C. The runtime or OS synchronizes the atomic expected-value check and waiter registration with notify. Coordinate suspension with the scheduler so that a notification after registration cannot be lost if it arrives before the thread stops running. The ISA adds no dedicated wait queue hardware or instructions.

The recommended single-core implementation uses IE.EXCHANGE to save and mask local interrupts, an atomic load for the comparison and scheduler coordination through the transition to blocked state. Restore the prior interrupt state on immediate return or resumption. Fault paths must preserve queue consistency. Future multicore implementations can coordinate with shared locks and atomics. The synchronization algorithm remains a software choice.

### 13ag — Timed atomic waits (decided)

Choose A + C. Software manages timed atomic waits. The reference runtime shares the kernel deadline queue and hardware timer (12l) with other events. The ISA adds no dedicated timeout instructions and leaves the scheduling algorithm to software.

Check the expected value first. On a match, a zero timeout expires without blocking and a negative timeout waits indefinitely. For a positive timeout, convert nanoseconds using FREQUENCY_HZ and round up to timer resolution. Account for rollover and the reserved disarm value when programming COMPARE (12f, 12m).

Synchronize notification and timeout expiration under 13af so exactly one completes the wait. Remove or invalidate the losing registration and update COMPARE whenever the earliest outstanding deadline changes.

## 14 — Boot and reset

### 14a — Initial CPU execution state (decided)

Choose C. On reset release, the platform supplies the physical address of a 128-byte, 128-byte-aligned universal execution context descriptor (08j). The core uses the existing context restoration machinery to read and structurally validate the descriptor (09c–09d) before installing the initial state. There is no outgoing context to save, no target operand to consume and no self-switch check. The loaded PC supplies the initial instruction address.

The boot descriptor address and its CCP field serve separate purposes. A platform may place the boot descriptor in ROM and point CCP at writable storage for subsequent context saves. Read the boot descriptor from memory even if its address matches a pre-reset frozen CCP (25j).

Before reusing memory for boot, protect it from outstanding pre-reset CPU writes and DMA (25m–25n). Before releasing reset, the platform must resolve outstanding MMIO requests under 25o, stop or complete all pre-reset DMA and finish publishing the boot instructions, PC-relative operand records and boot data. Reset synchronizes them automatically, starting with the initial context descriptor read (25k–25l).

### 14b — Boot context load failure (decided)

Choose A. If the initial context load fails, enter the architectural fatal state (09e–09f) without installing partial state, attempting normal trap delivery or fetching the first instruction. Assert FATAL and report FATAL_REASON independently of memory writes. The platform controls recovery.

Report 0x08 if the supplied descriptor address fails the 128-byte alignment check, 0x09 if a required descriptor read fails, or 0x0A if all defined fields were read successfully but the loaded context fails structural validation (25v). These codes apply only to the initial context load.

### 14c — Initial interrupt state (decided)

Choose C. Require STATUS.IE = 0 and STATUS.IA = 0 in the boot context. Together with the reserved-bit rule in 25p, this requires the entire boot STATUS word to be zero. Reject any nonzero value before installing state and enter the fatal state with FATAL_REASON = 0x0A (14b). Only the initial context load requires both IE and IA to be clear. After controller reset (11a, 25h), maskable interrupts that become pending wait for normal delivery conditions (09r).

Load TCP from the boot descriptor. A nonzero TCP must be 128-byte aligned and permits synchronous trap delivery from the first instruction. With TCP = 0, a synchronous fault enters the fatal state directly (09q).

### 14d — Boot information handoff (decided)

Choose A. The boot environment places the 64-bit physical address of the boot information descriptor in the initial operand stack argument slot. After initialization (15b), the trusted WASM boot function receives it as its sole i64 parameter, local 0 at the function's FP (04c). The value is a physical address, independent of the boot context descriptor address in 14a. No dedicated register, instruction or additional context field is required.

### 14e — Initial function entry (decided)

Choose B. The trusted translator generates a bootstrap stub in the boot module. The initial PC points to the stub and MCP selects that module instance. The boot environment supplies an empty call stack (CSP = CSB) and places the argument from 14d at SP − 8 on the operand stack.

The stub calls the generated initializer first (15b). After it returns, the stub executes an ordinary CALL LOCAL targeting the boot function (04p). The boot call checks stack capacity, allocates the 24-byte call frame and sets the callee FP to the argument slot. The boot function initializes its own additional locals on entry (20k). The saved return PC points to the instruction following the call in the stub. No reset-specific call machinery is required.

### 14f — Boot function return (decided)

Choose D. Trusted software defines the bootstrap stub's behavior after the boot function returns. By default the translator emits an infinite WAIT loop after CALL LOCAL. A platform may substitute its own return handling.

```text
    CALL LOCAL initialize
    CALL LOCAL boot
idle:
    WAIT
    BR idle
```

The loop leaves interrupt controls unchanged. Normal delivery and wake rules apply (11l–11n). The loop may spin when WAIT acts as a no-op or a controller-eligible request stays pending with delivery blocked. Boot return alone signals neither termination nor a fatal error.

### 14g — Platform control interface (decided)

Choose D. Defer a dedicated HALT instruction. Trusted software uses a standardized memory-mapped platform control peripheral for intentional platform management. Apply the existing MMIO rules, including dedicated 64 KiB pages (13i), physical address bit 63 set (13n) and per-core ordering (13e–13f).

The default boot return path remains the WAIT loop in 14f. Architectural fatal-state reporting (09e–09f) remains independent of MMIO availability.

### 14h — Initial platform control operations (decided)

Choose D. The initial platform control peripheral supports platform shutdown, system reset and reporting a 64-bit exit status. Defer extended power management, distinct warm and cold reset requests, suspend and resume, per-core startup and shutdown, and watchdog integration.

### 14i — Platform command and exit status interface (decided)

Choose B. The platform control peripheral exposes two dedicated write-only registers. Byte offsets are relative to the peripheral base.

| Offset | Register | Width | Write effect |
| --- | --- | --- | --- |
| 0x00 | SHUTDOWN | 64 bits | Request shutdown with the written value as the exit status |
| 0x08 | RESET | 64 bits | Request system reset with the written value as the reset reason (14j) |

A single indivisible SHUTDOWN write delivers the request and all 64 exit status bits together. No separate exit status register or preparatory write is required.

### 14j — RESET write value (decided)

Choose B. A single RESET write supplies the platform with a system reset request and an opaque 64-bit reason. Software defines the meaning of every value, including zero. Hardware forwards all 64 bits unchanged and performs the same reset for every value. This resets the CPU, interrupt controller and timer (25h–25i).

### 14k — Reset cause and reason retention (decided)

Choose C. The platform control peripheral exposes two read-only registers describing the most recent system reset. Capture both values for the same event and retain them across reset so the next boot environment can read them. Reads leave the values unchanged. No nonvolatile storage across power loss is required.

RESET_CAUSE identifies the reset source. For a reset triggered by a RESET write, RESET_REASON preserves all 64 software-supplied bits (14j), including a valid zero. For other reset sources, RESET_REASON reads as zero. Use RESET_CAUSE to distinguish these cases.

### 14l — Reset cause encoding (decided)

Choose B. The read-only 64-bit RESET_CAUSE register reports one 8-bit code in bits 7–0. Bits 63–8 are reserved. Assigning a code does not require a platform to implement the corresponding reset source.

| Code | Reset source |
| --- | --- |
| 0x00 | Unknown |
| 0x01 | Power-on |
| 0x02 | Software reset through RESET |
| 0x03 | External reset |
| 0x04 | Watchdog expiration |
| 0x05 | Fatal-state recovery |
| 0x06 | Debugger-requested reset |
| 0x07 | Brownout |
| 0x08 | Thermal protection |
| 0x09–0x7F | Reserved for architectural extensions |
| 0x80–0xFF | Platform-defined extensions |

### 14m — Simultaneous reset requests (decided)

Choose B. When multiple requests compete for the same system reset, the platform selects one winner using deterministic, platform-defined arbitration. Report the winning source in RESET_CAUSE (14l). If a software RESET write wins, capture that write's full 64-bit value in RESET_REASON. Otherwise report zero in RESET_REASON, even if a software request also occurred. Retain both fields as one record under 14k.

### 14n — Platform control register layout (decided)

Apply the fault priority in 25g to the platform control registers.

Choose A. Reserve one dedicated 64 KiB-aligned MMIO page for platform control. All offsets are in bytes from the peripheral base. Each register accepts only naturally aligned, indivisible 64-bit accesses.

| Offset | Register | Access |
| --- | --- | --- |
| 0x00 | SHUTDOWN | Write-only |
| 0x08 | RESET | Write-only |
| 0x10 | RESET_CAUSE | Read-only, bits 63–8 read as zero |
| 0x18 | RESET_REASON | Read-only |
| 0x20–0xFFFF | Reserved | Unmapped |

Validate the original access before any side effects. Raise PHYSICAL_ACCESS_FAULT (0x0060) with reason UNSUPPORTED_WIDTH (0x05) for other widths, UNSUPPORTED_ALIGNMENT (0x06) for misalignment and UNSUPPORTED_OPERATION (0x07) for reads of write-only registers or writes to read-only registers. Aligned 64-bit accesses to reserved offsets raise UNMAPPED (0x01) under 09l.

### 14o — Platform control discovery (decided)

Choose B. Fix PLATFORM_CONTROL_BASE at `0x8000000000000000` on every platform. Reserve the first 64 KiB MMIO page, `0x8000000000000000–0x800000000000FFFF` inclusive, exclusively for the registers and reserved offsets in 14n. Trusted software can use this address without reading the boot information descriptor. No platform control base field is needed. The platform still assigns CONTROLLER_BASE and TIMER_BASE outside this page (11k, 12k).

### 14p — Execution after shutdown or reset requests (decided)

Choose B. Once the platform accepts a SHUTDOWN or RESET write, the issuing core stops executing instructions and accepting interrupts until the platform shuts down or resets it. No instruction following the accepted write may commit or produce observable effects. Reset starts a new boot sequence under 14a. The stop is intentional and does not assert FATAL. For requests still outstanding when reset intervenes, see 25o.

The rule applies through both MMIO access paths (13a). Merely buffering the write does not establish platform acceptance. A rejected write raises PHYSICAL_ACCESS_FAULT under the normal access rules and does not trigger this stop.

### 14q — Platform command acceptance (decided)

Choose A + C. SHUTDOWN and RESET writes complete synchronously. Successful MMIO write completion guarantees that the platform has accepted responsibility for the command and triggers the issuing-core stop in 14p. The platform may finish the shutdown or reset later. An intermediate buffer cannot acknowledge success merely for queuing the request.

The handshake is implementation-defined. The initial implementation uses the ordinary bus write acknowledgement. Failed completion raises PHYSICAL_ACCESS_FAULT under 09l–09m. Clear RESTARTABLE whenever retry safety is uncertain.

### 14r — Platform command timeout (decided)

Choose C. The platform determines whether physical transactions time out and how long to wait. This applies to all peripherals, including SHUTDOWN and RESET writes awaiting acceptance. Without a timeout mechanism, the core may wait indefinitely for a response.

If the interconnect reports a timeout, raise PHYSICAL_ACCESS_FAULT (0x0060) with reason TIMEOUT (0x04). Clear RESTARTABLE if command acceptance is uncertain (09m). Once the platform acknowledges acceptance, the core stops under 14p. The platform handles recovery if the accepted command fails to finish.

### 14s — Boot information descriptor structure (decided)

Choose C. Use a fixed, versioned header with independently allocated resource tables. The header provides CONTROLLER_BASE (11k), TIMER_BASE and TIMER_INTERRUPT_ID (12k) at fixed offsets. A physical pointer and entry count identify the separate physical memory map (13h). The number of memory regions does not affect the header size.

The boot environment supplies the descriptor and trusted boot software interprets it. The CPU only passes its physical address under 14d.

### 14t — Boot information header size and alignment (decided)

Choose D. The initial boot information header occupies 256 bytes (0x100) at a 64-byte-aligned physical address. Independently allocated resource tables are outside those 256 bytes.

### 14u — Boot information header layout (decided)

Choose B + C. Divide the header into four 64-byte sections, each containing eight naturally aligned 64-bit slots. Slot indices run from 0 through 7 within each section. The byte offset of slot i is the section offset plus 8 × i.

| Header byte offsets | Section | Purpose |
| --- | --- | --- |
| 0x00–0x3F | Identification | Header identification, version and size |
| 0x40–0x7F | Platform | Interrupt controller and timer information |
| 0x80–0xBF | Memory | Physical memory map information |
| 0xC0–0xFF | Boot Resources | Optional opaque boot data (14al–14am) and six reserved slots |

### 14v — Boot information identification fields (decided)

Choose B. Use three 64-bit slots for identification. Offsets are in bytes from the header base.

| Offset | Field | Initial contents |
| --- | --- | --- |
| 0x00 | MAGIC | Eight ASCII bytes `WASMBOOT` in increasing address order, read as `0x544F4F424D534157` little-endian |
| 0x08 | VERSION | Major in bits 63–32 and minor in bits 31–0, initially 1.0 (`0x0000000100000000`) |
| 0x10 | HEADER_SIZE | Unsigned 64-bit header length in bytes, initially 256, excluding resource tables |
| 0x18–0x3F | Reserved | Five zero-filled slots |

Increment the major version for incompatible format changes and the minor version for backward-compatible additions.

### 14w — Boot information platform fields (decided)

Choose A. Use three 64-bit slots for platform information and reserve the remaining five. Offsets are in bytes from the header base.

| Offset | Field | Contents |
| --- | --- | --- |
| 0x40 | CONTROLLER_BASE | 64 KiB-aligned physical address of the interrupt controller (11k) |
| 0x48 | TIMER_BASE | 64 KiB-aligned physical address of the timer (12k) |
| 0x50 | TIMER_INTERRUPT_ID | Timer interrupt source ID in bits 31–0, bits 63–32 zero (12k) |
| 0x58–0x7F | Reserved | Five zero-filled slots |

The kernel reads MAX_SOURCE_ID and CAPABILITIES from the controller (11e) and FREQUENCY_HZ from the timer (12i). PLATFORM_CONTROL_BASE is fixed by 14o.

### 14x — Boot information memory fields (decided)

Choose B. Use three unsigned 64-bit fields for the physical memory map (13h) and reserve the remaining five slots. Offsets are in bytes from the header base.

| Offset | Field | Contents |
| --- | --- | --- |
| 0x80 | MEMORY_MAP_BASE | Physical address of the first entry |
| 0x88 | MEMORY_MAP_COUNT | Number of entries |
| 0x90 | MEMORY_MAP_ENTRY_SIZE | Size of each entry in bytes, including any padding |
| 0x98–0xBF | Reserved | Five zero-filled slots |

For zero-based index i below MEMORY_MAP_COUNT, the entry address is `MEMORY_MAP_BASE + i × MEMORY_MAP_ENTRY_SIZE`. The explicit stride lets readers skip trailing fields added by compatible extensions.

### 14y — Physical memory region ranges (decided)

Choose A. Each entry describes one contiguous physical address range using two unsigned 64-bit fields. BASE is the physical address of the first byte. LENGTH is the number of bytes in the region.

Reject zero LENGTH. Then require `LENGTH - 1 <= UINT64_MAX - BASE` to prevent address wraparound. The last byte is `BASE + (LENGTH - 1)` and may be at UINT64_MAX.

### 14z — Physical memory region classification (decided)

Choose B. Each physical memory map entry reports two independent classifications. The physical memory type identifies what backs the region. Boot-time usage tells the kernel allocator whether and when it may allocate the region. For example, RAM occupied by the running kernel and free RAM share a physical type but have different usage classifications.

Physical attributes such as cacheability (13h) remain separate from both classifications. Boot software interprets the classifications. They do not change hardware access rules.

### 14aa — Initial physical memory types (decided)

Choose C. Each physical memory map entry carries an unsigned 8-bit physical memory type.

| Value | Type | Meaning |
| --- | --- | --- |
| 0x00 | Invalid | Never valid in a map entry |
| 0x01 | RAM | Ordinary writable memory |
| 0x02 | ROM | Ordinary read-only memory |
| 0x03 | MMIO | Memory-mapped peripherals |
| 0x04–0x7F | Reserved | Future architectural extensions |
| 0x80–0xFF | Platform-defined | Platform-specific extensions |

Under 13n, every address in a RAM or ROM region must have bit 63 clear. Every address in an MMIO region must have bit 63 set. Coverage follows 14ah. The kernel excludes unknown types from general-purpose allocation regardless of the reported boot-time usage.

### 14ab — Boot-time usage classifications (decided)

Choose D. Each physical memory map entry carries an unsigned 8-bit boot-time usage field independent of the physical memory type (14aa).

| Value | Usage | Meaning |
| --- | --- | --- |
| 0x00 | RESERVED | Excluded from general-purpose allocation by default |
| 0x01 | AVAILABLE | Immediately available for allocation |
| 0x02 | BOOT_RECLAIMABLE | Available once the kernel no longer needs the boot data or storage in this region |
| 0x03–0x7F | Reserved | Future architectural extensions |
| 0x80–0xFF | Platform-defined | Platform-specific extensions |

The kernel treats unknown usage values as RESERVED. A zero-initialized usage field therefore excludes the region from allocation.

### 14ac — Physical memory type and usage compatibility (decided)

Choose C. The boot environment must use the following combinations for the standard types and usages in 14aa–14ab.

| Physical type | Valid boot-time usages |
| --- | --- |
| RAM | RESERVED, AVAILABLE, BOOT_RECLAIMABLE |
| ROM | RESERVED |
| MMIO | RESERVED |

The kernel chooses how to handle an invalid combination. It may reject the map or continue with the affected region excluded from allocation. ROM and MMIO must never enter the general-purpose RAM allocator. The CPU does not validate these combinations.

### 14ad — Physical memory cacheability (decided)

Choose A. Each physical memory map entry reports one CACHEABLE bit. A zero guarantees uncached access. A one permits caching and leaves the cache policy implementation-defined. All MMIO regions must be uncached and report CACHEABLE = 0.

The bit reports the physical memory subsystem's policy across all aliases (13g–13h). It does not configure caching or establish DMA accessibility.

### 14ae — DMA accessibility reporting (decided)

Choose D. Platform software and drivers determine which physical memory ranges each device can reach for DMA. They check device reachability separately from the cacheability requirements in 13g and 14ad. The initial physical memory map has no DMA accessibility field. Defer standardized DMA discovery to peripheral design.

### 14af — Physical memory map entry layout (decided)

Choose B. Each initial entry occupies 32 bytes at a 32-byte-aligned physical address. MEMORY_MAP_BASE must be 32-byte aligned. The initial MEMORY_MAP_ENTRY_SIZE is 32 bytes. Readers use the reported stride under 14x. Alignment applies to the entry itself, independent of the region granularity in 13i.

| Entry byte offset | 64-bit field | Contents |
| --- | --- | --- |
| 0x00 | BASE | Physical address of the first byte (14y) |
| 0x08 | LENGTH | Region length in bytes (14y) |
| 0x10 | ATTRIBUTES | Packed fields below |
| 0x18 | Reserved | Reserved for future extensions |

| ATTRIBUTES bits | Field | Definition |
| --- | --- | --- |
| 7–0 | TYPE | Physical memory type (14aa) |
| 15–8 | USAGE | Boot-time usage (14ab) |
| 16 | CACHEABLE | Physical cacheability (14ad) |
| 63–17 | Reserved | Future extensions |

### 14ag — Physical memory map ordering and overlap (decided)

Choose A. Entries must appear in strictly ascending unsigned BASE order. Regions must not overlap. After validating each range under 14y, require each subsequent BASE to exceed the preceding region's last byte. Gaps are permitted.

The boot environment may merge adjacent regions with identical attributes or leave them separate. Merging map entries does not change the dedicated MMIO page boundaries required by 13i.

### 14ah — Physical memory map coverage (decided)

Choose A. At boot, the map must cover every physical region, including reserved RAM, ROM, MMIO and platform-specific regions. Physical addresses outside all entries are unmapped. This includes gaps between entries and addresses before the first or after the last entry.

Report each peripheral's full dedicated MMIO pages (13i), including unused offsets. Accesses to unimplemented registers still follow the peripheral's physical access fault rules.

### 14ai — Boot information storage and lifetime (decided)

Choose C. The boot environment may place the boot information header, each resource table and the optional opaque boot data block (14ao) independently in RESERVED ROM, RESERVED RAM or BOOT_RECLAIMABLE RAM. Neither AVAILABLE RAM nor MMIO may hold these structures.

Each structure must remain valid and unchanged until the kernel finishes using it. The kernel may reclaim BOOT_RECLAIMABLE storage once it no longer needs any data in that region (14ab). Copying the header alone does not copy the tables it references. RESERVED storage remains excluded from general-purpose allocation.

### 14aj — Boot information version compatibility (decided)

Choose B. The kernel requires a supported major version and accepts newer minor versions within that major. Minor revisions must preserve the offsets and meanings of existing fields. Readers ignore unfamiliar optional additions. Incompatible changes require a new major version (14v).

Validate the reported sizes before reading the corresponding structures. A version 1.0 reader requires HEADER_SIZE of at least 256 bytes and MEMORY_MAP_ENTRY_SIZE of at least 32 bytes. The map base and stride must preserve 32-byte entry alignment (14af). Use HEADER_SIZE as the header extent and advance through the map by the reported MEMORY_MAP_ENTRY_SIZE (14x), skipping unfamiliar trailing fields.

### 14ak — Reserved boot information fields (decided)

Choose B. Producers must zero all bits, slots and sections reserved by the boot information version they write, in both the header and memory map entries. Readers ignore fields reserved in the version they understand, even when nonzero. This allows compatible minor revisions to assign those fields (14aj).

Unknown values in defined TYPE and USAGE fields still follow 14aa and 14ab. Hardware-consumed structures retain their own validation rules.

### 14al — Boot parameters (decided)

Choose D. The boot information header describes one optional opaque data block using two unsigned 64-bit fields. BOOT_DATA_BASE holds the block's physical address and BOOT_DATA_LENGTH holds its length in bytes. The bootloader and kernel agree on the contents and encoding. The CPU does not interpret the block. The initial WASM function still receives only the boot information descriptor address (14d).

### 14am — Boot data field placement (decided)

Choose C. The first two 64-bit slots of Boot Resources hold the opaque boot data fields. Offsets are in bytes from the header base (14u).

| Offset | Field | Contents |
| --- | --- | --- |
| 0xC0 | BOOT_DATA_BASE | Physical address of the block |
| 0xC8 | BOOT_DATA_LENGTH | Length in bytes |
| 0xD0–0xFF | Reserved | Six slots governed by 14ak |

### 14an — Boot data presence (decided)

Choose D. When boot data is absent, the bootloader must set both BOOT_DATA_BASE and BOOT_DATA_LENGTH to zero. The kernel determines presence solely from BOOT_DATA_LENGTH. If the length is zero, the kernel ignores BOOT_DATA_BASE even if it is nonzero. A nonzero length indicates a present block, including when its physical base address is zero.

### 14ao — Boot data storage and lifetime (decided)

Choose A. A present opaque boot data block follows 14ai. It must remain valid and unchanged until the kernel finishes using it. Copying the header alone leaves the block in its original storage. The kernel may reclaim BOOT_RECLAIMABLE storage only after it no longer needs the block or any other data in that region.

### 14ap — Boot data alignment (decided)

Choose A. BOOT_DATA_BASE may identify any byte address in storage permitted by 14ao. BOOT_DATA_LENGTH gives the exact byte count with no padding or rounding requirement. Zero length still indicates absence (14an). The bootloader and kernel may agree on stricter alignment for a particular data format.

### 14aq — Boot data across physical memory regions (decided)

Choose B. A present boot data block may span any number of adjacent physical memory map entries. The entire byte range must be covered without gaps or address wraparound. All entries it touches must satisfy 14ao and have identical defined attributes (TYPE, USAGE and CACHEABLE in version 1.0). Merging or splitting such entries under 14ag preserves the block's validity.

### 14ar — Overlap between boot information structures (decided)

Choose A. The boot information header, each resource table and any present opaque boot data block must occupy pairwise disjoint physical byte ranges. Adjacent ranges and shared physical pages are permitted. Use the full HEADER_SIZE, MEMORY_MAP_COUNT × MEMORY_MAP_ENTRY_SIZE (including padding) and BOOT_DATA_LENGTH for the respective extents.

The lifetime rules in 14ai still apply. The kernel may reclaim a whole shared page only when all storage on that page is eligible for reclamation.

### 14as — Cross-region placement of the header and resource tables (decided)

Choose B. Apply 14aq independently to the header, each resource table and any present opaque boot data block. Each structure occupies one contiguous physical range without gaps or address wraparound. All map entries covering that structure must satisfy 14ai and agree on every defined attribute (TYPE, USAGE and CACHEABLE in version 1.0).

Different structures may have different attributes. Each retains its own alignment requirements and the non-overlap rule in 14ar.

### 14at — Live execution state at boot handoff (decided)

Choose A. At handoff, the boot environment must mark all RAM occupied by live execution resources as RESERVED (14ab). This includes translated code, both stacks, module contexts and their live resources, execution and trap context descriptors, and active page tables.

The kernel must exclude these ranges from initial allocation and automatic boot reclamation. It may explicitly release storage it owns once execution no longer depends on it.

### 14au — Identifying kernel-owned reservations (decided)

Choose A. Trusted software defines how the kernel identifies its own reservations. RESERVED excludes a range from general allocation but grants no ownership. The bootloader and kernel may use the opaque boot data block (14al), linker metadata or an agreed memory layout. The architecture adds no ownership fields or tables.

## 15 — Firmware preparation and loading

### 15a — Initial firmware image preparation (decided)

Design for B and implement C first. The trusted toolchain validates and translates firmware ahead of time, statically links imports, assigns resource addresses and generates startup code to initialize writable state before the WASM boot function runs. The initial firmware requires no runtime translation, dynamic linking or dynamic resource allocation at startup.

Keep module instantiation in software. A future trusted runtime loader can allocate resources, resolve imports and instantiate translated modules using the same architectural descriptors and calling conventions.

### 15b — Startup initialization entry (decided)

Choose B. The trusted translator generates an initialize function in the boot module with no parameters or results. The bootstrap stub invokes it with an ordinary `CALL LOCAL initialize` before `CALL LOCAL boot` (14e–14f).

The initializer's FP equals the incoming SP, leaving the boot information pointer one slot below its frame. After initializing writable resources, `RETURN 0` restores the original SP (04s). The boot call then receives the pointer in place without a copy or reload.

### 15c — Reset-time dependencies of the initializer (decided)

Choose B. At reset release the platform supplies the boot execution context, accessible startup code, usable operand and call stacks, and the boot information argument (14a–14e). The boot module context, shared metadata and local function descriptors must support the initializer and any startup helpers it calls (04q).

Trusted startup software may use physical accesses and local calls to prepare the remaining resources. Linear memory contents, globals, WASM tables and import bindings may start uninitialized. Startup software must establish each resource before its first use, including use by a helper or enabled trap handler.

### 15d — Boot module context header at reset (decided)

Choose C. Of the module context pointers, only METADATA at MCP + 0x20 must be valid for initial local calls (04q). The header still follows 04k, including its alignment and zero RESERVED field. Trusted software may populate other resource pointers later in a writable header, before their first use (15c).

The first implementation statically links all present resource pointers and leaves absent categories zero. The header can reside in ROM even when its pointers reference RAM that the initializer will populate.

### 15e — Initializing writable firmware state (decided)

Choose B. The linker emits an ordered initialization table in the firmware image. The generated initializer (15b) uses a reusable trusted routine to process entries in order. ZERO clears a RAM range. COPY transfers bytes from the firmware image into RAM. A later COPY can populate part of a previously zeroed range.

The table is a private convention between the linker and startup routine. The routine uses existing physical loads and stores (13a–13c) before linear memories are ready. The CPU does not parse the table, and the boot information header needs no additional fields.

### 15f — Initialization table entry format (decided)

Choose A. The linker emits fixed 32-byte entries with four unsigned 64-bit fields. Offsets are in bytes from the start of each entry. The startup routine advances by 32 bytes after each operation.

| Offset | Field | Meaning |
| --- | --- | --- |
| 0x00 | OPERATION | Explicit ZERO or COPY operation code |
| 0x08 | SOURCE | Physical source address for COPY, ignored for ZERO |
| 0x10 | DESTINATION | Physical address of the first RAM byte to write |
| 0x18 | LENGTH | Number of bytes to zero or copy |

The operation code alone selects the operation. Physical address zero remains usable as a COPY source. The format is private to the toolchain (15e).

### 15g — Initialization table discovery and termination (parked, toolchain only)

How should the startup routine locate the table and determine when to stop processing entries?

## CPU design review guidelines

### How to continue in a new chat

If future verification uncovers an architectural issue, review the relevant settled sections before proposing alternatives. Later explicit updates supersede earlier examples.

Work through **one decision at a time**. Explain why the choice matters to the CPU, compare concrete options, recommend one with trade-offs and ask the designer to choose. After agreement, record the decision in DESIGN.md, update affected sections and move the resume pointer to the next question. Distinguish architectural guarantees, first implementation choices and deferred extensions.

Specify observable CPU behavior and architectural guarantees. Leave internal organization to the implementation unless it affects an architectural contract. Where timing or resource limits matter to software, specify the required guarantee and its scope. Keep illustrative hardware designs separate from requirements.

Keep the focus on CPU behavior and hardware. Preserve the platform and boot contracts in 10–14. Retain 15a–15f as software notes. Leave 15g, linker formats, startup routines and OS policy parked unless a hardware dependency requires clarification.

**Design target.** First build a standalone single-core microcontroller running translated firmware. Preserve a path to a general-purpose Wasm OS. Read 01–03 for scope, 04–07 for execution and addressing, 08–10 for trusted execution and traps, and 11–14 for platform constraints. The 64-bit datapath, untagged 64-bit slots, separate stacks, trusted translation and absence of general-purpose registers are settled.

## 16 — Native instruction encoding

### 16a — Native instruction width (decided)

Each native instruction occupies one 32-bit little-endian word at a 4-byte-aligned byte address (09d, 13d). Sequential execution advances PC by 4 bytes. Branch displacements count instructions from the current PC (04w). Instruction traps that report the raw word zero-extend it to 64 bits (08r). Standard Wasm remains the portable input.

Choose 32 bits for larger inline operands and branch reach. In the trial formats, the nine-instruction loop in 01 occupies 36 bytes with 32-bit words and 18 bytes with 16-bit words. A six-instruction local call and load from memory 1 at byte offset 304 occupies 24 bytes with the 32-bit layout. The 16-bit layout uses 12 bytes of code and a 16-byte operand record, requiring two extra 64-bit reads. These are worked examples. Actual density and fetch traffic depend on the workload and final encoding.

### 16b — Opcode and format structure (decided)

Choose the 8-bit grouped opcode map. Bits 31–24 give the primary opcode and select how the decoder interprets bits 23–0. Grouping operations such as integer and floating-point arithmetic preserves a full 24-bit payload for operand-heavy instructions.

| Format | Bits 23–0 | Examples |
| --- | --- | --- |
| Single field | One operand, with interpretation selected by the opcode | Direct branch displacement, local index, immediate result count, PC-relative record displacement |
| Split fields | Two operands, with the split selected by the opcode | Memory index and byte offset, two unwind counts |
| Subopcode | Bits 23–16 select the operation within the group. Bits 15–0 are available for family-specific operands. | Integer and floating-point operations |

Reserve a dedicated primary-opcode range for system instructions. The first core relies on trusted translation for system authorization (08a–08e). Decode and validate the full instruction word before checking hardware availability. Reserved primary opcodes, reserved subopcodes and other invalid bit patterns raise ILLEGAL_INSTRUCTION. A valid encoding for a recognized operation without hardware support raises UNIMPLEMENTED_INSTRUCTION before resolving any operand record or changing operand state (08r, 25a).

See 16e for numeric opcode values, range boundaries and instruction-specific field layouts.

### 16c — Extended operands (decided)

Use inline fields for operands that fit and protected PC-relative operand records for extended forms. An extended form occupies one 32-bit instruction word. Its 24-bit payload is a signed displacement in 8-byte units from the instruction address rounded down to an 8-byte boundary.

    record_address = align_down(current_PC, 8) + sign_extend(disp24) × 8

Compute the address without wrapping. The signed displacement reaches from −67,108,864 through +67,108,856 bytes relative to the aligned PC. The opcode selects the record layout. Records consist of naturally aligned little-endian 64-bit words. A full-width constant or a single large resource index uses one word. An extended scalar memory operand uses two words, carrying a full 64-bit static byte offset and a 32-bit memory index. Two 32-bit bulk-operation indices can share one word. The exact opcode and record field assignments follow in 16e.

The trusted translator and loader establish the whole record in protected, readable ordinary memory and keep it immutable for the code's execution lifetime. Module instances may share the code and its records. Enforce the control-flow rules in 04f.1 so record bytes cannot become instruction targets. The loader may place records in multiple nearby pools. Code and operand records use physical addresses on the first core (22a). Publish both under 22d.

After the hardware availability check, the selected execution path resolves and validates the record before consuming operands or committing any instruction effects (25a). On the hardware path, a failed physical read saves the instruction PC and follows 09i–09m. The extended load or store uses the same overflow, bounds and permission checks as its inline form (05f.1, 08w).

### 16d — Long branches and large stack counts (decided)

Use signed 24-bit inline displacements for JMP, JZ and JNZ. For a farther unconditional branch, use JMP.X with a signed 64-bit displacement in one PC-relative operand record (16c). The record reference counts 8-byte slots from the aligned instruction PC. The displacement inside the record counts 4-byte instructions from the address of JMP.X itself (04w).

For a distant JNZ target, emit `JZ +2` followed by JMP.X. For a distant JZ target, emit `JNZ +2` followed by JMP.X. For K contiguous cleanup words between the inverted conditional and the final jump, skip by K + 2 words from the conditional itself. If that displacement exceeds +8,388,607, use the long skip in 20j. The conditional consumes its operand once. An interrupt or retryable JMP.X record fault resumes at the appropriate instruction boundary with the condition already consumed and any completed cleanup committed.

RETURN moves at most 32 results. For results already at the frame base, use RETURN.PLACED with an unsigned 24-bit count or RETURN.PLACED.X with an unsigned 32-bit count in a one-word record (20h–20i). Use two unsigned 12-bit inline counts for UNWIND and one record containing two unsigned 32-bit counts for UNWIND.X. These counts cover the result and temporary-depth limits of the existing descriptors (04l). Use widened arithmetic for slot-count sums and byte offsets. For UNWIND and UNWIND.X, only the source of the counts differs. Apply the same stack and frame semantics (04s–04t).

### 16e — Opcode assignments and instruction formats (decided)

The primary opcode assignments, group selectors, operand fields and record layouts below define the native encoding.

#### Primary opcodes and group selectors

Give inline memory and atomic access variants separate primary opcodes so the word can carry an 8-bit memory index and 16-bit byte offset. Use grouped selectors for arithmetic and system operations, where stack operands leave room in the word.

Bits 31–24 are the primary opcode. In the tables, `Z` requires bits 23–0 to be zero, `U24` and `S24` are unsigned and signed 24-bit fields, and `P24` is the signed record reference in 16c. `U16` uses bits 15–0 with bits 23–16 zero. A pair uses its first operand in the high bits of the field. Group selectors use bits 23–16. All unassigned opcodes and selectors are reserved. Stack effects list inputs from deepest to topmost and count 64-bit slots.

| Primary | Instruction | Payload | Stack effect or transfer |
| --- | --- | --- | --- |
| `01`, `02`, `03` | NOP, DROP, SELECT | Z | No effect, `value → ∅`, or `first, second, cond → selected` with the first selected on nonzero |
| `04`, `05` | I32.CONST, I64.CONST | S24 | `∅ → value`. Extend to the named width and zero the high 32 slot bits for I32 |
| `06` | CONST.X | P24 | `∅ → raw 64-bit slot` from the record |
| `08`, `09`, `0A` | INT, FP, FP.SAT | Group selector, low 16 bits zero | Unary or binary operation as defined by the selector |
| `10`, `11`, `12` | JMP, JZ, JNZ | S24 | JMP consumes nothing. JZ and JNZ consume the condition on both paths (04w–04x) |
| `13` | JMP.X | P24 | Same as JMP, using the record displacement (16d) |
| `14`, `15` | UNWIND, UNWIND.X | U12/U12 discard and preserve, or P24 | Move the preserved slots and drop the intervening slots (04t) |
| `16` | RETURN | U24 result count, 0–32 | Move the results and restore the caller frame (04h, 04s) |
| `17`, `2F` | RETURN.PLACED, RETURN.PLACED.X | U24 result count or P24 | Restore the caller with results already at the callee FP (04s, 20h–20i) |
| `18`, `19`, `1C`, `1D` | CALL LOCAL, TAIL_CALL LOCAL, CALL LOCAL.X, TAIL_CALL LOCAL.X | U24 local descriptor index or P24 | Use arguments in place for CALL, replace the frame for TAIL_CALL (04c, 04p–04q) |
| `1A`, `1B` | CALL STACK, TAIL_CALL STACK | Z | Consume the resolved descriptor and MCP above the arguments (04o–04p) |
| `1E`, `1F`, `2C` | UNREACHABLE, TRAP, BREAKPOINT | Z, U16 cause, or U24 breakpoint ID | Trap under 08r or 08z. TRAP retains the two diagnostic operands |
| `20`, `21`, `22`, `23` | LOCAL.GET, LOCAL.SET, LOCAL.TEE, BINDING.GET | U24 index | `∅ → value`, `value → ∅`, store and retain top, or `∅ → descriptor, MCP` |
| `24`–`27` | GLOBAL.GET direct, GLOBAL.SET direct, GLOBAL.GET indirect, GLOBAL.SET indirect, in that order | U24 original Wasm index | `∅ → value` for GET or `value → ∅` for SET (07a–07j) |
| `28`–`2B` | TABLE.GET, TABLE.SET, TABLE.SIZE, MEMORY.SIZE, in that order | U24 resource index | `element_index → ref`, `element_index, ref → ∅`, or `∅ → count` for SIZE (04z, 05g.1) |
| `2D`, `2E` | STACK.MOVE, STACK.MOVE.X | U10 destination depth, U9 source depth, U5 count − 1, or P24 | Copy 1–32 slots within the current frame, preserving SP, FP and CSP (20e–20g) |
| `30`–`3B` | Extended forms of `20`–`2B`, with primary opcode increased by `0x10` | P24 | Same operation with one record index |
| `3C` | LOCALS.ZERO | Bits 4–0 encode count − 1, bits 23–5 zero | Initialize 1–32 additional local slots at SP and advance SP by 8 bytes per slot (20k–20l) |
| `40`–`56`, `60`–`76` | Scalar linear loads and stores | U8 memory/U16 byte offset, or P24 | `address → value` for loads or `address, value → ∅` for stores |
| `57`, `58`, `59` | TAIL_CHECK LOCAL, LOCAL.X, STACK | U24 descriptor index, P24 or Z | Check capacity at FP without consuming arguments or the target pair (20m) |
| `5A`, `5B`, `5C` | TAIL_CALL.PLACED LOCAL, LOCAL.X, STACK | U24 descriptor index, P24 or Z | Enter the checked target with arguments at FP, reusing the control frame (20m) |
| `80`–`BE`, `BF` | Atomic accesses | U8 memory/U16 byte offset, or P24 for ATOMIC.X | Stack effect determined by the access variant below |
| `C0` | ATOMIC.FENCE | Z | No stack change (03i, 19) |
| `C1`–`C6` | MEMORY.FILL, MEMORY.COPY, MEMORY.INIT, then their three extended forms in the same order | U24 memory, U12/U12 destination/source memory, U12/U12 memory/data segment, or P24 | Consume destination, fill value or source, and length on completion (13q) |
| `E0` | SYSTEM | Group selector and arguments below | Per selector. The system primary range is `E0`–`EF` |

Reuse the published Wasm numeric opcode values as group selectors within these assigned ranges. INT accepts `45`–`5A`, `67`–`8A`, `A7`, `AC`–`AD` and `C0`–`C4`. Its unary selectors are `45`, `50`, `67`–`69`, `79`–`7B`, `A7`, `AC`–`AD` and `C0`–`C4`. Other INT operations take two operands. FP accepts `5B`–`66`, `8B`–`A6`, `A8`–`AB` and `AE`–`BB`. Its comparisons and arithmetic selectors `5B`–`66`, `92`–`98` and `A0`–`A6` take two operands. Other FP operations and all FP.SAT operations take one operand. FP.SAT uses Wasm `FC` selectors `00`–`07`. Integer and floating-point operations each produce one result, with width and trap behavior per 03b, 04e and 08s. The translator can erase reinterpretation operations because the slot bits already represent both types. [WebAssembly binary instruction tables](https://webassembly.github.io/spec/core/binary/instructions.html)

The scalar memory primary opcode is the Wasm memory opcode `28`–`3E` plus `0x18` for inline or `0x38` for extended. These opcodes determine access width, sign extension and result width. Keep scalar floating-point loads and stores as bit transfers on the load/store unit. [WebAssembly memory instruction encodings](https://webassembly.github.io/spec/core/_download/WebAssembly.pdf#page=192)

For an atomic variant, let `variant = 7 × operation + shape`. Operation ordinals are load, store, add, subtract, and, or, xor, exchange and compare-and-exchange. Shape ordinals are i32 with 8-, 16- and 32-bit accesses, followed by i64 with 8-, 16-, 32- and 64-bit accesses. The inline primary opcode is `0x80 + variant`. `ATOMIC.X` carries the same variant in its record. Load and store have the scalar load/store stack effects. Other read-modify-write variants take `address, value` and return the old value. Compare-and-exchange takes `address, expected, replacement` and returns the old value. Narrow results zero-extend to their Wasm result width and obey 04e. Apply 08w and the MMIO rules in 13k–13l.

| Record for P24 | First 64-bit word | Second 64-bit word |
| --- | --- | --- |
| CONST.X | Raw slot bits. Translator preserves the slot invariants in 04e | — |
| JMP.X | Signed 64-bit displacement from JMP.X, in instruction units | — |
| UNWIND.X | Unsigned discard count in bits 63–32 and preserve count in bits 31–0 | — |
| RETURN.PLACED.X | Unsigned result count in bits 31–0, upper bits zero | — |
| STACK.MOVE.X | Destination depth in bits 33–0, count − 1 in bits 38–34, upper bits zero | Source depth in bits 33–0, upper bits zero |
| Extended index operations (including TAIL_CHECK LOCAL.X and TAIL_CALL.PLACED LOCAL.X) and MEMORY.FILL.X | Unsigned index. MEMORY.SIZE.X and MEMORY.FILL.X use bits 31–0 with upper bits zero | — |
| Extended scalar memory and ATOMIC.X | Unsigned 64-bit static byte offset | Unsigned memory index in bits 31–0. For ATOMIC.X, bits 39–32 hold variant `0`–`62`. Other bits are zero |
| MEMORY.COPY.X, MEMORY.INIT.X | First index in bits 63–32 and second in bits 31–0, in inline operand order | — |

| SYSTEM selector | Operation | Stack effect or transfer |
| --- | --- | --- |
| `00`, `01` | WAIT, IE.EXCHANGE | No stack change, or `requested_IE → old_IE` (11l–11n, 09s–09u) |
| `02`–`04` | CONTEXT.RESTORE, CONTEXT.SWITCH, CONTEXT.SAVE | Restore and switch take a descriptor pointer. Save takes no operand (09a–09d, 10p) |
| `08`–`0B`, `0C`–`0F` | Physical load, physical store, each in 8-, 16-, 32-, 64-bit order | `physical_address → value` or `physical_address, value → ∅` (13a–13c) |
| `10`–`12` | TLB.FLUSH, TLB.FLUSH.SPACE, TLB.FLUSH.PAGE | No operands, translation word, or translation word and page number (06o–06q). Reserve these selectors in the initial contiguous-only profile |
| `13` | CODE.SYNC | `∅ → ∅`. Synchronize instruction fetch and PC-relative operand-record reads on the executing core (22d–22e) |
| `14` | CPU.INFO | `selector:i32 → value:i64`. Query the executing core. Unknown capability selectors return zero (24b–24d) |
| `20`, `21` | BOUNDS.GET, BOUNDS.SET | `∅ → bound` or `new_bound → ∅`. Bits 1–0 select SB, SL, CSB or CSL in that order |

SYSTEM requires its low 16 bits to be zero except the bound selector for BOUNDS.GET and BOUNDS.SET. BOUNDS.SET validates the proposed bound before committing (04g). Invalid writes raise INVALID_STACK_BOUNDS (08x.1).

Translate `ref.null` to a zero constant, `ref.is_null` to `i64.eqz`, and `ref.func` through the runtime's opaque reference representation (04n). Keep `br_table`, signature checks and the remaining runtime operations on the paths in 04m–04p, 04u, 04z, 05g.1 and 13ad. MEMORY.FILL, MEMORY.COPY and MEMORY.INIT remain recognized with the initial software fallback in 03d.

#### Decode and continuation checks

- Validate instruction words against the assigned formats before selecting a hardware or emulation path. Reserved bits and encodings raise ILLEGAL_INSTRUCTION. UNIMPLEMENTED_INSTRUCTION preserves the operands and reports the zero-extended word in INFO_0. On the fallback path, firmware resolves and validates any P24 record using the interrupted PC (25a) and advances that PC by 4 only after successful completion (08r, 13q).
- Check PC alignment on context installation (09d). Compute targets and record addresses without wrapping. Raise ILLEGAL_INSTRUCTION for a computed target or any part of a record outside the 64-bit address range, or a record with a reserved field or variant. Apply the physical address window checks in 22c at fetch or record access. The trusted translator and loader validate code targets and records before publishing them.
- On the hardware path, a failed operand record read raises PHYSICAL_ACCESS_FAULT with SOURCE `0x12` and the record-read flags in 09o. Report the failed physical transaction address and width. Preserve the instruction PC and apply 09m. Subsequent stack, memory, table, context and device operations retain their existing fault rules.
- A far conditional branch commits its condition pop at the conditional instruction. Once cleanup commits, a later interrupt or restartable record fault at JMP.X resumes at JMP.X. Restart of a partially completed bulk instruction follows 13q–13w. Stack sequences resume at native instruction boundaries (20b, 20c.2). Extended counts do not exempt an instruction from the work limit. The translator accounts for expanded cleanup when computing branch displacements (20j).

#### Worked encodings

| Instruction | Word | Record or effect |
| --- | --- | --- |
| LOCAL.GET 7 | `0x20000007` | Fetch bytes `07 00 00 20` |
| I32.CONST −7 | `0x04FFFFF9` | Push `0x00000000FFFFFFF9` |
| I32.ADD | `0x086A0000` | Selector `6A` |
| F64.ADD | `0x09A00000` | If emulated, INFO_0 is `0x0000000009A00000` |
| I64.LOAD memory 1, offset 304 | `0x41010130` | Wasm variant `29` plus `18` hex |
| I64.LOAD.X at `0x1004`, record at `0x1018` | `0x61000003` | Record words `0x0000000100000000`, `0x000000000000012C` for memory 300 and byte offset 4 GiB |
| JZ +2 | `0x11000002` | At `0x1000`, branch to `0x1008` if the popped condition is zero |
| JMP.X at `0x1004`, record at `0x1018` | `0x13000003` | Record `0x0000000000BFFBFF` targets `0x03000000` |
| LOCALS.ZERO 1 | `0x3C000000` | Zero one slot and advance SP by 8 |
| LOCALS.ZERO 6 | `0x3C000005` | Zero six slots and advance SP by 48 |
| LOCALS.ZERO 32 | `0x3C00001F` | Zero 32 slots and advance SP by 256 |
| STACK.MOVE 80,70,32 | `0x2D1408DF` | First chunk of the example in 20e |
| STACK.MOVE.X 1024,512,32, record displacement +3 | `0x2E000003` | Record words `0x0000007C00000400`, `0x0000000000000200` |
| UNWIND 20,3 | `0x14014003` | Discard 20 and preserve 3 |
| UNWIND.X, record displacement +3 | `0x15000003` | Record `0x0000138800000003` discards 5,000 and preserves 3 |
| TAIL_CHECK LOCAL 7 | `0x57000007` | Check local descriptor 7 |
| TAIL_CHECK LOCAL.X, record displacement +3 | `0x58000003` | Record contains index `0x0000000001000000` |
| TAIL_CHECK STACK | `0x59000000` | Leave the target pair in place |
| TAIL_CALL.PLACED LOCAL 7 | `0x5A000007` | Enter local function 7 using the prepared arguments |
| TAIL_CALL.PLACED LOCAL.X, record displacement −2 | `0x5BFFFFFE` | Record contains index `0x0000000001000000` |
| TAIL_CALL.PLACED STACK | `0x5C000000` | Consume the checked target pair and enter the callee |
| RETURN 32 | `0x16000020` | Move 32 results and restore the caller |
| RETURN.PLACED 70 | `0x17000046` | Restore the caller after the moves in 20h |
| RETURN.PLACED.X, record displacement +3 | `0x2F000003` | Record `0x0000000001000000` specifies 16,777,216 results already in place |

## 17 — Integer execution

### 17a — Integer semantics and ALU organization (decided)

ALU organization is left to the implementation. A core may share or separate i32 and i64 execution hardware. No particular internal operand extension, width selection or result formatting circuit is required.

- The decoded instruction determines operand and result widths and signed interpretation (03a, 16e). For signed i32 operations the sign bit is bit 31, even though the slot's upper half is zero.
- Addition, subtraction and multiplication wrap modulo 2^32 or 2^64 according to the operation width. Division and remainder follow Wasm semantics and the trap rules in 08s.
- Every i32 result has bits 63–32 clear when produced in a slot, including cached and emulated results (04e).
- Integer comparisons and eqz produce exactly i32 zero or one, including for i64 inputs. JZ and JNZ test the full slot. There are no architectural arithmetic flags (04x).

### 17b — Integer instruction interruption (decided)

Choose C. If an eligible asynchronous interrupt arrives during an INT instruction, the core may abandon uncommitted work and take the interrupt, or finish the instruction first. The interrupted context must reflect one of two states.

- **Before commit.** Save the PC of the INT instruction with SP and all operands unchanged. Resuming that context retries the instruction.
- **After successful commit.** Save the next PC with the complete result and stack update in place. Resuming that context does not repeat the instruction.

No partial result or intermediate stack change is visible. Arithmetic traps follow 08s. The interrupt delivery requirements in 09u still apply. Section 21 covers general latency guarantees and fault priority.

## 18 — Scalar floating point

### 18a — Floating-point emulation guarantees (decided)

Choose A. Unless the corresponding HW_ACCEL bit guarantees complete hardware coverage (24h), software must allow for UNIMPLEMENTED_INSTRUCTION on any valid operation in the FP or FP.SAT group. The first core may implement any subset directly, including none. Firmware must provide the remaining operations under 03b and 08r. Both paths must preserve Wasm results and traps.

Scalar floating-point loads and stores remain bit transfers under the normal memory rules. Reinterpretation preserves the slot bits and requires no FP instruction (04e, 16e).

### 18b — Precise floating-point emulation (decided)

Choose A. Use the existing synchronous trap and context restore mechanisms. No dedicated emulation completion instruction is required. On UNIMPLEMENTED_INSTRUCTION, the handler decodes the original word in INFO_0 and uses INTERRUPTED_CCP to access the saved context and its memory-backed operands (04a, 08k–08n, 08r).

Let S be the original saved SP. Compute the outcome before changing the interrupted state. On success, write one result slot following 04e.

| Operation | Input slot addresses | Result address | New saved SP |
| --- | --- | --- | --- |
| Unary | S − 8 | S − 8 | S |
| Binary | S − 16 (left), S − 8 (right) | S − 16 | S − 8 |

Advance the saved PC by 4 bytes on success. Keep the interrupted context unavailable for resumption until the result, SP and PC updates are complete, even if the handler is interrupted. Resume with CONTEXT.RESTORE (09a).

If a trapping conversion fails, leave the original PC, SP and operands unchanged. Deliver INVALID_CONVERSION for that context with the original zero-extended instruction word in INFO_0 and zero in INFO_1 (08s). Saturating conversions produce a result even for NaN or out-of-range inputs.

### 18c — Floating-point results (decided)

Choose B. Whenever Wasm permits a choice of NaN result for a scalar floating-point operation, both native execution and emulation produce the positive canonical NaN. Use `0x7FC00000` for f32 and `0x7FF8000000000000` for f64. The f32 slot still has zero upper bits (04e).

Preserve exact bits where Wasm specifies them. Loads, stores and reinterpretation preserve NaN payloads and signs. For abs, neg and copysign, apply the specified sign operation and preserve all other magnitude bits, including any NaN payload. Follow Wasm rules for rounding, signed zero, subnormals and trapping versus saturating conversions (08s, 18b).

## 19 — Atomics and memory consistency

### 19a — Atomic access to RAM (decided)

Choose A. Every RAM region backing a Wasm linear memory, shared or unshared, must support all valid atomic loads, stores and read-modify-write operations at 8, 16, 32 and 64 bits. Require natural alignment to the number of bytes accessed, independent of the operand slot width. Misaligned accesses trap under 08w.

Each atomic access is indivisible with respect to interrupts and overlapping accesses by participating memory masters (03i). Compare-and-exchange observes the old value and conditionally replaces it in one indivisible operation. The implementation may use multiple internal transfers if it preserves this guarantee. Explicit Wasm atomic accesses to MMIO remain prohibited (13k–13l).

### 19b — Memory ordering and fences (decided)

Choose A. Preserve observable program order for RAM reads and writes from each core, including ordinary accesses, shared globals and atomics. For example, if a core stores DATA and then READY, participating observers must not see the READY store become visible ahead of the DATA store. Internal buffering and reordering are permitted when they preserve these guarantees.

Wasm atomic loads, stores, read-modify-write operations (including unsuccessful compare-and-exchange) and ATOMIC.FENCE are sequentially consistent. They participate in a single total order consistent with each core's program order. ATOMIC.FENCE is a full memory barrier. All preceding RAM reads and writes are ordered before all following RAM reads and writes on that core.

Ordering does not make ordinary split transfers indivisible (05f.3). Global transfers retain their local interrupt guarantee (07j). Preserve MMIO ordering and DMA coherence rules (13e–13g). A fence does not perform cache maintenance or guarantee completion of device work. Code publication follows 22d. Wait queues remain in software and multicore implementation remains deferred (03i).

## 20 — Operand and call stack visibility and recovery

### 20a — Stack visibility (decided)

Choose B. During execution, backing memory may lag the live operand stack and call stack. Stack operations and local accesses must always observe the latest committed values, including when a slot changes roles (04c).

On successful synchronous trap entry, CONTEXT.SWITCH or CONTEXT.SAVE, memory is authoritative for the saved context. All live operand slots, locals and call frames must be current before the handler or incoming context can inspect them. Restoration must honor authorized edits to that image, including emulation results (18b). Within a translated stack sequence, the saved PC identifies the next native instruction and the stacks reflect completed instructions (20b).

An asynchronous interrupt may freeze both stacks without writing them back. Trusted software must successfully execute CONTEXT.SAVE before inspecting or modifying the frozen context in memory. A failed save leaves the frozen state authoritative. Direct restoration from that state requires no writeback (10l–10r).

### 20b — Stack fault recovery (decided)

Revised by 20c.1–20c.2. Preserve progress at native instruction boundaries. Check capacity for the complete frame before the first stack change (04f.2, 08x). A failed capacity check leaves both stacks unchanged. Preserve overlap-safe moves and the exact checked call target throughout the sequence (04o, 04s–04t).

A restartable physical fault resumes at the faulting native instruction. Earlier instructions stay committed. Apply 09m to all effects of the faulting instruction. If partial writes prevent safe retry, clear RESTARTABLE. No rollback of the sequence is required.

### 20c — Stack progress representation (superseded by 20c.2)

The earlier choice to allocate descriptor fields for progress within a stack instruction is withdrawn. Use the ordinary saved PC and architectural stack state between bounded instructions. The bulk memory progress rules in 13p–13w are unchanged.

### 20c.1 — Resident CPU stacks (decided)

Trusted software must provide resident, accessible physical RAM for both CPU stacks within their configured bounds before activating a context. Keep that backing resident while the context executes or remains frozen in hardware. Establish backing before expanding a stack's bounds. These requirements also apply to handler stacks. CPU stacks use physical addresses on the first core (22a). Compiler-managed stacks in Wasm linear memory follow 05d–06.

Capacity exhaustion still raises STACK_OVERFLOW before either stack changes, allowing software to supply more space and retry (08x). A physical stack access failure may leave the context unrecoverable. Report PHYSICAL_ACCESS_FAULT under 09j–09o when trap delivery succeeds. No rollback or partial-transfer progress record is required solely to make a physical failure retryable. Clear RESTARTABLE unless safe resumption is guaranteed. Preserve the frozen state on a failed CONTEXT.SAVE (10q). Failure to save state or establish the handler during trap entry remains fatal (09e–09f).

### 20c.2 — Stack interrupt opportunities (decided)

Choose C. Bound the work of each native stack instruction. The trusted translator splits larger operations into a sequence of bounded instructions. Each instruction completes before accepting an asynchronous interrupt that arrives during its execution. Apply normal interrupt delivery rules at each boundary. Resume at the next instruction without repeating earlier moves or initialization.

This covers large result moves, branch unwinding, tail-call argument relocation and local initialization. Retain the Wasm semantics in 03c and 04, including parameter reuse, result order, default local values and tail-call frame reuse. The lowering and encodings in 04 and 16e are subject to this rule. No stack progress fields are needed in 08j. Elapsed time through a stall follows 21c.

### 20d — Stack work limit (decided)

Choose D. A native stack instruction may move or initialize at most 32 operand slots in total (256 destination bytes). Count each slot moved once, regardless of source reads or bus width. Argument relocation and callee local initialization take place in separate instructions (20k). Apply the same limit to inline and extended forms.

Fixed control-frame work (04h), parameter reuse in place and pointer adjustments consume none of this budget. For example, `UNWIND.X 10000,0` can discard 10,000 slots in one instruction. The translator splits larger moves and initialization across instruction boundaries (20c.2). The limit matches the byte budget in 13t without imposing a cycle bound or a 32-value limit on Wasm signatures.

### 20e — Translation of large stack operations (decided)

Choose A. Introduce one generic `STACK.MOVE destination_depth, source_depth, count` for bounded relocation within the operand stack. Depths count 8-byte slots down from the next-free SP. Copy up to 32 consecutive slots starting at `SP − 8 × source_depth` to the range starting at `SP − 8 × destination_depth`. Preserve slot bits and order as if the source were read before writing any destination. Leave SP, FP and the call stack unchanged.

For downward relocation, emit chunks from lowest to highest address so earlier writes cannot destroy later inputs. Each instruction completes independently (20b). For example, translate `UNWIND 10,70` as follows.

```text
STACK.MOVE 80,70,32
STACK.MOVE 48,38,32
STACK.MOVE 16,6,6
UNWIND     10,0
```

Keep ordinary UNWIND and RETURN for moves within the limit. Large returns require a final transfer that restores the caller without moving the results again. The same primitive can relocate tail-call arguments.

### 20f — STACK.MOVE range rules (decided)

Choose B. Both complete ranges must lie within the current operand frame [FP, SP), including parameters, locals and temporaries. Neither range may reach the caller's frame. For each source and destination depth D and a common count N, require

    1 ≤ N ≤ 32
    N ≤ D ≤ (SP − FP) / 8

Depth 1 denotes the top slot. Each range starts at SP − 8 × D and extends toward higher addresses. Preserve slot order and the overlap-safe result specified in 20e. SP, FP and CSP remain unchanged.

The trusted translator proves these bounds at every reachable use and verifies that no still-needed value is lost, including across multiple moves. No additional runtime range checks are required for validated code (04f.2).

### 20g — STACK.MOVE encoding (decided)

Choose A. STACK.MOVE (`0x2D`) encodes unsigned destination depth in bits 23–14 and unsigned source depth in bits 13–5. Bits 4–0 encode count minus one, so zero means one slot and 31 means 32 slots. Depths are measured directly in slots (20f).

For destination depths above 1,023 or source depths above 511, use STACK.MOVE.X (`0x2E`) with a P24 reference to the two-word record in 16e. Each 34-bit depth covers the sum of the three unsigned 32-bit frame counts in 04l. Resolve both words before modifying any slot (16c). Both forms follow the same range and overlap rules.

### 20h — Completing large returns (decided)

Choose B. Use a distinct `RETURN.PLACED n` instruction to restore the caller without copying results (04s). The trusted translator must establish that the first n slots starting at the callee FP contain the ordered results on every incoming path. It may use this form even for small counts when the results are already in place. For more than 32 results, emit any required STACK.MOVE instructions first, then RETURN.PLACED. No separate adjustment of SP is needed.

For example, with SP = FP + 80 × 8 and 70 results at the top, emit the following sequence. The original SP remains unchanged until the final instruction. An interrupt between instructions resumes at the next instruction (20b).

```text
STACK.MOVE 80,70,32
STACK.MOVE 48,38,32
STACK.MOVE 16,6,6
RETURN.PLACED 70
```

### 20i — RETURN.PLACED encoding (decided)

Choose A. RETURN (`0x16`) accepts a U24 count from 0 through 32. Larger counts are invalid encodings under 16e. Reassign `0x17` to RETURN.PLACED with a U24 count. Use RETURN.PLACED.X (`0x2F`) with P24 for counts above 16,777,215. Resolve and validate the record before changing the frame (16c). Both placed forms have the same no-copy semantics for every supported count.

### 20j — Branches around expanded cleanup (decided)

Choose A. Use existing JZ, JNZ, JMP and JMP.X instructions. For br_if, consume the condition once. A zero condition skips all cleanup and the final jump. Compute displacements from the final instruction layout (04w, 16d). Each extended instruction occupies one word. Its operand record is separate.

For the four cleanup words in 20e, the continuation is six words from JZ. The final jump may use JMP.X without changing the skip distance.

```text
JZ +6
STACK.MOVE 80,70,32
STACK.MOVE 48,38,32
STACK.MOVE 16,6,6
UNWIND 10,0
JMP target
continuation:
```

If the continuation exceeds positive S24 reach, branch on the original condition over a JMP.X to the continuation. For a branch taken on zero, exchange JZ and JNZ in both patterns.

```text
JNZ +2
JMP.X continuation
... cleanup ...
JMP.X target
continuation:
```

An interrupt or restartable record fault resumes at the saved native PC. Never pop the condition again or repeat completed moves (20b).

### 20k — Call entry and large frames (decided)

Choose A. The callee initializes all additional locals. CALL and TAIL_CALL retain the full entry capacity check before any stack changes (04f.2, 08x). For expanded tail calls, TAIL_CHECK performs this check (20m). The check covers the complete frame, including parameters, all additional locals and maximum temporary depth. Preserve the checked target pair for STACK calls (04o). Ordinary calls push the control frame and tail calls reuse it. On transfer to the descriptor entry PC, parameters are in place and SP = callee FP + 8 × parameter_count.

The trusted translator starts the callee with enough LOCALS.ZERO instructions to initialize exactly the descriptor's additional local count, including private temporaries. Emit none for zero additional locals. Each LOCALS.ZERO N writes all-zero bits to N consecutive slots starting at SP, then advances SP by 8 × N on success. Require 1 ≤ N ≤ 32. All supported local types have an all-zero default (04n). No Wasm body instruction may run before initialization finishes.

For 70 additional locals, emit the following once at the callee entry, regardless of how the target was resolved.

```text
LOCALS.ZERO 32
LOCALS.ZERO 32
LOCALS.ZERO 6
```

At each interrupt boundary, only the parameters and the initialized prefix of the callee's locals are live in this frame. The saved PC identifies the next instruction. Resume without repeating the call or any completed initialization. Apply 20b–20c.1 to physical stack failures.

### 20l — LOCALS.ZERO encoding (decided)

Choose A. Use primary opcode `0x3C`. Bits 4–0 encode the number of slots minus one, as in STACK.MOVE. Every five-bit value is valid. Bits 23–5 are reserved and must be zero (16e). For zero additional locals, emit no instruction.

### 20m — Large tail-call argument lists (decided)

Choose A. Keep TAIL_CALL for up to 32 arguments. For more than 32 arguments the trusted translator emits the following sequence, using the same LOCAL or STACK target throughout.

1. TAIL_CHECK checks the complete replacement frame at the current FP under 04f.2. It requires no additional control frame and changes neither stack. On overflow, report STACK_OVERFLOW at TAIL_CHECK before moving arguments (08x).
2. Use STACK.MOVE or STACK.MOVE.X in increasing address order to place the arguments starting at FP (20e–20g). Omit moves when already in place. For P arguments, the source begins at depth P for LOCAL or P + 2 for STACK. Both modes start the destination at depth (SP − FP) / 8.
3. TAIL_CALL.PLACED transfers to the checked descriptor's entry PC without moving arguments. Retain FP, CSP and the original return record. Set SP to FP + 8 × P. Keep MCP for LOCAL or install the checked MCP for STACK, discarding the target pair. The callee initializes its own locals (20k).

For example, with 82 slots in the current frame, 70 arguments and the resolved pair on top, emit

```text
TAIL_CHECK STACK
STACK.MOVE 82,72,32
STACK.MOVE 50,40,32
STACK.MOVE 18,8,6
TAIL_CALL.PLACED STACK
```

The translator must prevent entry into the middle of the sequence except for valid resumption. Use the same immutable LOCAL descriptor or the original STACK pair without repeating binding or table lookup. Preserve the checked target and sufficient frame capacity across interruptions. Resume at the saved native PC with earlier moves committed (20b). No hidden check flag or target register is required.

### 20n — Large tail-call encoding (decided)

Choose A. Assign TAIL_CHECK primary opcodes `0x57`–`0x59` and TAIL_CALL.PLACED `0x5A`–`0x5C`, each in LOCAL, LOCAL.X, STACK order (16e). LOCAL uses U24. LOCAL.X uses P24 to read a single unsigned 64-bit descriptor index under 16c. STACK requires zero payload bits. The check and transfer must select the same target (20m). Relative displacements can differ because each instruction uses its own aligned PC.

Verify inline index 0xFFFFFF and extended index 0x1000000, both signs of P24, rejection of nonzero STACK payloads and rejection of mismatched targets by the translator. Test 32 and 33 arguments, overflow before any move, interruption after each move and a restartable final record fault without repeating earlier moves.

## 21 — Instruction fetch and retirement

### 21a — Control transfers and fetch faults (decided)

Choose A. A successful control transfer commits all of its effects, including the new PC, independently of whether the destination instruction can be fetched. For a fault fetching the next instruction, save that instruction's architectural PC and the state after all preceding instructions have committed (08i, 20a). A retry permitted by 09m resumes at the saved PC with that state. This applies to the selected path of a conditional branch, including fallthrough, and to call, tail-call and return destinations.

For example, if a cross-instance `CALL STACK` succeeds and the first callee instruction cannot be fetched, the saved context has the callee PC and MCP, the arguments in place, the target pair consumed and one committed return record. If a function descriptor read or the capacity check fails during the call, report the fault at the call PC under 09i or 08x. A failed `JMP.X` operand-record read likewise faults at `JMP.X` under 16c.

Deliver a fetch fault only when the active context requires that instruction at its architectural PC, subject to interrupt priority in 21b. Discard failures from abandoned paths or contexts. The first core can satisfy this by fetching from the selected PC after the preceding instruction commits. An implementation that fetches ahead may defer a fetch failure until the instruction is needed. Use the physical fault reporting in 09i–09o for failed instruction-word transactions. The first core uses physical PCs (22a).

### 21b — Interrupt priority at retirement (decided)

Choose A. After an instruction commits, check for an external halt first and an unbypassed execution breakpoint at the next architectural PC second (23b, 23k). If neither stops execution, take an already recognized, pending and eligible interrupt before reporting a fetch fault for the next instruction. Apply this ordering regardless of when an implementation detected the fetch failure. Save the committed state and the next architectural PC. Discard any earlier fetch failure and fetch the instruction again on return to that context.

For example, after a successful cross-instance call, the interrupted context contains the callee entry PC and the committed frame. If the required fetch fails again on resumption, report the fault under 21a. Apply 09u after operations that enable interrupts or install a context. Instructions already executing follow their own fault and interrupt rules, including INT interruption (17b), bounded stack operations (20c.2) and bulk progress checkpoints (13t–13u).

### 21c — Interrupt latency during stalls (decided)

Choose A. The architecture guarantees interrupt acceptance opportunities at instruction boundaries and the required bulk progress checkpoints (13t–13u). Accept recognized, pending and eligible interrupts at those opportunities under 09r, 09u, 10l and 21b, subject to halt priority for external requests (23b), execution breakpoints at instruction boundaries (23k) and bulk watchpoints at checkpoints (23u). Preserve the before-commit interruption option for INT (17b) and the instruction boundaries for bounded stack operations (20c.2).

An outstanding fetch or execution transaction can delay interrupt acceptance while the core waits for a response. If a fetch fails at the boundary, apply 21b before reporting the failure. Platforms may specify cycle bounds using their own execution, interconnect and peripheral response guarantees. The ISA's work limits measure progress in bytes or slots.

### 21d — Device access and speculation (decided)

Choose A. Issue a device read or write only after the instruction is on the selected execution path, all older instructions have resolved and the access has passed the checks required before issuing the request. Apply this rule to both MMIO paths in 13a and preserve the ordering in 13e–13f. A read can have a device side effect, such as consuming a FIFO entry.

Wait for the device interface to confirm success before retiring the instruction. Acceptance into a CPU or interconnect buffer alone is insufficient. A physical failure is reported at the issuing PC under 09i–09o. Set RESTARTABLE only if safe retry is guaranteed, including when the device might already have acted (09m). A pending interrupt can wait for the access to resolve (21c). Confirmation of the access and completion of work that the device performs in response follow the distinct contracts in 13e, 10w, 12n and 14p. Reset handling follows 25o.

## 22 — Addressing and memory hierarchy

### 22a — Addressing for code, CPU stacks and protected metadata (decided)

Choose A. The first core uses 64-bit physical byte addresses for code, PC-relative operand records, both CPU stacks and protected structures that hardware accesses. This includes PC and saved return PCs, the stack pointers and bounds, MCP, CCP, TCP and hardware-dereferenced addresses in protected module resources, including function descriptors and table backing storage. Boot and trap entry read physically addressed descriptors and install the context's physical execution addresses (08j, 14a).

Wasm linear memory instructions use offsets in the selected linear memory under 05d–06. Start with contiguous physical backing and retain the separate per-memory paging design. Defer system address translation. See 22b for protection from writable aliases and 22c for implemented physical address bits.

### 22b — Protection from writable aliases (decided)

Choose A. Trusted platform software protects the physical backing of translated code, operand records, CPU stacks and protected metadata from untrusted writes. The first core relies on trusted allocation and mapping, existing stack bounds and linear memory bounds and binding permissions (04f.1, 05h, 08a).

When creating, growing or changing permissions on a linear memory, ensure every writable range exposed to untrusted code excludes protected backing. Consider all bindings and address aliases that reach the same physical bytes. During normal execution, before reusing writable application backing for protected state, remove the writable mappings, make those changes effective and ensure outstanding writes to the range have completed. For outstanding CPU writes across reset, apply 25m.

Trusted drivers restrict DMA destinations to authorized backing for the lifetime of each transfer. Keep control of device registers that can direct writes to arbitrary physical addresses within trusted code (08e, 13a). Untrusted code may control a DMA-capable device only if the platform can confine its writes to authorized ranges. Account for in-flight DMA writes before reusing backing for protected state.

### 22c — Implemented physical address bits (decided)

Choose B. The first core implements physical address bits 39–0 and the ordinary memory or MMIO selector in bit 63 (13n). Bits 62–40 must be zero in an implemented physical address. The ordinary memory window spans `0x0000000000000000` through `0x000000FFFFFFFFFF`. The MMIO window spans `0x8000000000000000` through `0x800000FFFFFFFFFF`. Each window covers 1 TiB of address space and the platform defines which ranges are populated. CPU.INFO reports the low address width separately from the bit 63 selector (24i).

Keep 64-bit physical address fields and full-width address arithmetic. Validate the final physical addresses before issuing a transaction. An address with any of bits 62–40 set is unmapped and produces PHYSICAL_ACCESS_FAULT with reason UNMAPPED (09i–09m). Preserve the full failed transaction address in INFO_0 and apply the existing boot and trap entry failure rules (09e–09f, 14b). Unimplemented bits must never be truncated to select a resource. Apply existing range checks before split stores and at the required bulk transfer boundaries (05f.3, 13c, 13o–13u).

### 22d — Publishing translated code (decided)

Choose A. At runtime, trusted software explicitly synchronizes translated code and PC-relative operand records after writing them and before making their entry points reachable. Use a system instruction, `CODE.SYNC`, subject to the authority rules in 08a–08e. Publication applies to freshly loaded code and reused code storage. Reset supplies the initial synchronization for the platform-published boot image (25k). Keep the published code and records protected for their execution lifetime (04f.1, 16c, 22b).

On successful completion, subsequent instruction fetches and PC-relative operand-record reads on the executing core observe the core's preceding writes to that storage. Discard stale cached or prefetched bytes and prevent earlier in-flight reads from restoring them. An implementation without such stale state can satisfy the rule by making the older writes visible before subsequent reads. See 22e for the operand form and encoding.

### 22e — Code synchronization scope (decided)

Choose A. `CODE.SYNC` covers instruction fetch and PC-relative operand-record reads at all addresses on the executing core. It takes no operands and produces no stack value. One successful operation covers both translated code and any separate record pools written by the core before publication (22d). Defer range-based synchronization.

Use SYSTEM selector `0x13`, with the low 16 bits zero (16e). The instruction word is `0xE0130000`. A nonzero low field raises ILLEGAL_INSTRUCTION under the standard SYSTEM decode rules.

### 22f — Publishing linear memory bindings and descriptors (decided)

Choose A. Publish changes to the protected linear memory bindings and descriptors at an MCP change or a context installation (05i). Trusted software completes the updates before that boundary and keeps affected consumers from accessing partially updated state or using stale entries before publication. This applies to every binding of the affected memory, including aliases and accesses by interrupt or trap handlers.

At the boundary, invalidate the whole descriptor bank. Subsequent refills and uncached lookups must observe the core's earlier binding and descriptor writes. Discard any stale in-flight fills. A return from a growth service in a different module instance supplies the boundary. A same-instance updater must arrange an MCP change or context installation after the writes and before affected accesses resume. Context installation supplies the boundary even when it reinstalls the same MCP.

For example, when two bindings share a memory descriptor, write the new PAGE_COUNT after zeroing the added backing under 05g.1, then return across the MCP boundary. Both bank entries are invalidated. Each subsequent lookup sees the new count and applies the permissions of its own binding. With future paging, use the applicable TLB invalidations in 06o–06q as part of publication when page mappings or cached leaf state change.

### 22g — Publishing table descriptors (decided)

Choose A. The runtime quiesces access to the affected table before copying or changing its backing or updating the shared descriptor (05a–05b). Finish existing accesses and keep new accesses from using the table until publication. Cover every binding, runtime helper, interrupt handler and trap handler that could access it.

When growth moves the backing, preserve the existing entries in order and initialize the added entries with the supplied reference. When growth stays within the backing allocation, initialize the added entries in place. Publish the resulting BASE and SIZE with ordinary 64-bit stores while access remains paused. Make both descriptor fields and all entries visible before allowing TABLE.GET, TABLE.SET, TABLE.SIZE or runtime access to resume. Every alias uses the same updated descriptor. Release old backing only after its accesses have finished and publication has succeeded.

On a failed allocation or limit check, preserve the old descriptor and table contents and return the appropriate failure value (04y). The first core can use ordinary memory reads of the descriptor through the load/store unit (04z, 19b).

### 22h — Publishing function bindings (decided)

Choose A. The trusted loader checks each import signature and completes both words of its FUNCTIONS binding before the module instance becomes callable (04l–04p). Apply 22d to any newly written target code and operand records before making them reachable. Published descriptor and MCP pairs are fixed for the importing instance's lifetime. To use different pairs, publish a new instance.

Trusted software keeps the targets of published bindings valid and preserves the exact pair already resolved by an interrupted or suspended call under 04o and 20m. Wasm table entries follow their own access and growth rules (04z, 22g).

### 22i — Publishing trap entry descriptors (decided)

Choose A. Trap and interrupt entry observe the current memory image selected by the pre-entry TCP, including descriptor writes completed earlier on that core. Validate the selected image under 09d. Entry is ordered after those writes. The first core can read the descriptor directly. Any transparent cache must supply the same current image (08h, 09p).

Trusted software completes descriptor edits before an entry can use the modified image. For example, prepare a fresh descriptor at an inactive address and select it by installing a context with the new TCP (09p). Publish any newly written handler code and operand records under 22d before making them reachable. Explicit context restoration continues to follow the memory and frozen-state rules in 09a and 10m–10r.

### Synchronization by resource

| Resource being updated | Required synchronization |
| --- | --- |
| Translated instructions and their PC-relative operand records | Reset synchronizes the boot image (25k). At runtime, complete writes and execute local CODE.SYNC before publication (22d–22e). |
| Boot context, initial stack contents and startup data | Complete publication before reset release. Reset synchronizes boot data before the first descriptor read (25l). |
| Linear memory bindings and descriptors | Keep affected consumers quiescent until an MCP change or context installation invalidates the descriptor bank (05i, 22f). |
| Future paged linear memory mappings | Use the required TLB.FLUSH scope after updating page tables and before affected accesses resume (06o–06q). Publish any descriptor changes under 22f as part of the same update. |
| Table descriptors | Pause access to the affected table until the backing and its shared descriptor are consistent (22g). |
| Function bindings and trap entry descriptors | Complete initialization or edits before the binding or descriptor can be used (22h–22i). |
| DMA buffers | Use the buffer attributes and MMIO ordering in 13e–13g. Confirm device completion before reusing backing that the device can still access (22b). |

After a mapping change, a split scalar store checks the whole access before writing either part (05f.3, 06s). A resumed bulk instruction uses current translations for its remaining work and preserves the writes recorded in its saved progress (13p–13w). When retiring backing previously used for DMA, complete both the CPU mapping update and device-side use before reassigning the physical bytes.

## 23 — Debugging and observability

### 23a — Debug control for the first core (decided)

Choose A. The first core supports external halt and resume by an authorized debugger. Halt at a precise native instruction boundary or a resumable bulk progress checkpoint (13q–13u, 21c). A halt works even with IE clear or TCP zero and requires no firmware cooperation, trap entry, context save or additional stack space. BREAKPOINT remains a synchronous trap under 08r.

Preserve the complete architectural execution state, including committed bulk progress and any authoritative frozen context (10l–10r, 20a). An outstanding memory or device transaction can delay halt acknowledgment. The ISA sets no cycle bound. Once halted, execute no instructions and take no interrupts until resume or reset. On resume, apply normal interrupt eligibility and delivery rules before executing the next instruction. The fatal state retains its separate recovery rules (09e–09f).

### 23b — Halt and interrupt priority (decided)

Choose A. When the core recognizes both an external halt request and a pending eligible interrupt at the same native instruction boundary or resumable bulk checkpoint, halt before interrupt entry. Preserve the current context and any committed bulk progress. Leave the interrupt pending. On resume at an instruction boundary, apply 23k, including any requested bypass (23i). At a resumable bulk checkpoint, reevaluate pending interrupts under 09u and 10l before continuing the operation.

If interrupt entry has already begun, finish entry and halt before executing the first handler instruction. Entry failure follows 09e–09f. A halt request does not suppress a synchronous fault from an instruction already executing.

### 23c — Single-step support (decided)

Choose A. From the halted state, an authorized external debugger can request a hardware single-step without modifying code. On successful retirement of one native 32-bit instruction, halt automatically with all its effects committed and the next architectural PC visible (16a, 21a). For a branch this is the selected destination or fallthrough, for a call the callee entry and for a return the caller's continuation. Apply halt priority under 23b at that boundary.

Debugger software can group native steps to follow a translated Wasm instruction. The hardware requires no mapping back to Wasm instruction boundaries.

### 23d — Interrupts during single-step (decided)

Choose A. Single-step preserves normal interrupt eligibility and delivery (09u, 10l, 21c). If the core accepts an interrupt on step resume or before the stepped instruction retires, complete interrupt entry, end the step and halt at the handler entry PC before executing its first instruction. No instruction retires in this case. Entry failure follows 09e–09f.

Preserve the interrupted context under 10l, including unchanged operands for an abandoned INT instruction (17b) or committed progress at a resumable bulk checkpoint (13q–13u). If the instruction retires first, the automatic halt takes priority over an interrupt at that boundary (23b–23c).

### 23e — Synchronous traps during single-step (decided)

Choose A. If a synchronous trap occurs before the stepped instruction retires, complete normal trap entry, end the step and halt at the handler entry PC before executing its first instruction. No instruction retires during the step. Save the interrupted context and make both interrupted stacks current in memory under 08k and 20a. Supply the four handler arguments under 08n. Apply halt priority under 23b at handler entry. If entry fails, apply 09e–09f.

This includes UNIMPLEMENTED_INSTRUCTION (08r). For example, stepping a floating-point instruction that requires software emulation stops at handler entry before emulation begins (18a).

### 23f — Bulk checkpoints during single-step (decided)

Choose A. When hardware executes memory.copy, memory.fill or memory.init, a single step continues through intermediate progress checkpoints until the instruction retires, unless an external halt, interrupt, synchronous trap or watchpoint halt intervenes (23a–23e, 23u). At successful completion, consume the operands, advance PC and halt (13q, 23c). The 256-byte and page boundary rules in 13t–13u still provide halt and interrupt opportunities. They do not limit the total bytes transferred in one step.

The first core steps through software emulation one native instruction at a time. If a trap invokes the emulator, the triggering step ends at handler entry (23e).

### 23g — Hardware execution breakpoints (decided)

Choose A. An authorized external debugger can set hardware execution breakpoints at exact, 4-byte-aligned physical instruction addresses (16a, 22a). When the architectural PC matches an enabled breakpoint, halt before executing that instruction unless explicitly bypassed under 23i. Preserve the matching PC and complete execution state under 23a. Speculative fetches on abandoned paths cannot trigger a breakpoint (21a).

A hardware breakpoint requires no code modification or trap entry. Executing the BREAKPOINT instruction still raises the synchronous trap in 08r. Defer conditional, range and context-specific matching.

### 23h — Execution breakpoint capacity (decided)

Choose B. The first core provides the authorized external debugger with at least four simultaneous hardware execution breakpoints (23g). Each can be programmed, enabled and disabled independently. Implementations may provide more. This guarantee covers execution breakpoints only. Capacity discovery is parked with 23ac.

### 23i — Resuming from an execution breakpoint (decided)

Choose C. An authorized debugger can explicitly request a one-time execution breakpoint bypass on either resume or single-step (23a, 23c). Without that option, both requests respect enabled breakpoints regardless of the previous halt reason.

The bypass suppresses all hardware execution breakpoint matches at the starting PC for the initial execution attempt. It leaves every breakpoint enabled as configured and does not suppress the BREAKPOINT instruction trap (08r). After retirement, check breakpoints normally even if the instruction branches back to its own PC.

### 23j — Breakpoint bypass on interruption or fault (decided)

Choose A. The one-time bypass belongs to the individual resume or single-step request (23i). It expires when the starting instruction retires or when interrupt or synchronous trap entry begins, whichever occurs first. This includes an interrupt accepted before the instruction starts. No context save or restore carries the bypass.

Check execution breakpoints normally in the handler and on return to the interrupted context. If a return or fault retry selects the original PC and the breakpoint is still enabled, it matches again. Continuing past that match requires a fresh bypass request or disabling the matching breakpoints.

### 23k — Execution breakpoint priority (decided)

Choose A. At an instruction boundary, apply the following order, including on resume and single-step.

1. Honor an external halt request (23b).
2. Halt on an enabled execution breakpoint matching the architectural PC unless bypassed (23g–23j).
3. Accept a recognized, pending and eligible interrupt (09u, 10l).
4. Report a fetch fault for that PC if required (21a–21b).
5. Execute the instruction.

A breakpoint match requires no successful fetch. For example, after a branch to an inaccessible address with a matching breakpoint, halt with the branch committed and PC at the destination. Leave any pending interrupt pending and deliver no fetch fault while halted. On resume with bypass, an eligible interrupt still precedes a fetch fault. Entry consumes the bypass (23j).

### 23l — Hardware data watchpoints (decided)

Choose A. The first core supports hardware data watchpoints. An authorized external debugger can independently select read and write detection for each watchpoint, allowing reads only, writes only or both. A qualifying match can halt the core without code instrumentation. See 23q for scalar halt timing.

### 23m — Watchpoint address space (decided)

Choose A. The first core matches watchpoints against physical byte addresses (22a–22c). For a qualifying linear memory access, use the resolved physical address. Qualifying accesses through different modules or bindings that resolve to the same physical address match the same watchpoint. Preserve the ordinary memory or MMIO selector in bit 63 (13n).

A watchpoint stays at its configured physical address if the backing moves. To follow relocated data, the debugger must update the watchpoint. Defer matching by linear memory identity and offset.

### 23n — Watchpoint access classes (decided)

Choose B. Watchpoints cover explicit linear memory and physical loads and stores, including MMIO through either path (13a), atomic memory accesses (19a) and bulk memory data transfers (13p–13w). They also cover the authoritative global value read or written by GLOBAL.GET or GLOBAL.SET (07a) and the table entry read or written by TABLE.GET or TABLE.SET (04z). For an indirect global, match the value access only. TABLE.SIZE reads no table entry.

Classify accesses by operation. Implicit binding, descriptor and pointer lookups, CPU stack and local operations, call frame maintenance and hardware context transfers do not qualify. An explicit physical store by trusted software still qualifies when it targets stack or descriptor storage. Exclude instruction fetches, discarded speculative accesses, internal cache maintenance and independent DMA transfers.

### 23o — Watchpoint address matching (decided)

Choose B. A qualifying access matches if any physical byte it reads or writes in an enabled direction lies within the watched range (23l–23n). Use the architectural access width and address, independent of alignment, bus width or internal splitting (05f.3, 13c). Exclude extra bytes fetched or transferred solely for implementation purposes, including cache-line fills.

For example, a write watchpoint on byte `0x1004` matches a four-byte store starting at `0x1002` and an eight-byte store starting at `0x1000`. A four-byte store starting at `0x1000` ends at `0x1003` and does not match.

### 23p — Watchpoint range size and alignment (decided)

Choose B. Each first-core watchpoint covers one contiguous physical range of 2^n bytes for any integer n from 0 through 16 inclusive (1 byte through 64 KiB). The base address must be a multiple of the range size. Defer arbitrary byte ranges.

Alignment applies to the watched range. Access alignment still follows the instruction and memory type (05f.3, 13c, 19a). For example, an unaligned four-byte RAM store starting at `0x1006` overlaps an eight-byte watchpoint starting at `0x1008` under 23o.

### 23q — Watchpoint halt timing (decided)

Choose B. For a matching scalar load or store that retires successfully, halt immediately after retirement with the instruction's effects committed, the operand stack updated and PC at the next instruction. Apply halt priority under 23b. Resume from that boundary under 23k without repeating the access or requiring a watchpoint bypass.

For a split scalar access, halt only after the entire instruction retires (05f.3, 13c). For MMIO, wait for device confirmation under 21d. A read may already have consumed a FIFO entry when the debugger gains control.

### 23r — Watchpoints on faulting scalar accesses (decided)

Choose B. If a qualifying scalar data access matches a watchpoint and raises PHYSICAL_ACCESS_FAULT, complete normal synchronous trap entry and halt before the first handler instruction executes (23e). Match the architectural access under 23o even when a constituent transaction of a split access fails. Bounds or permission checks that reject the access before issue produce their normal traps without a watchpoint halt. If trap entry fails, apply 09e–09f.

Distinguish this faulting match from a successful retirement (23q). Preserve the original fault information and RESTARTABLE semantics (09i–09o). The match establishes neither which bytes changed nor whether a device acted. It gives no additional permission to retry.

### 23s — Watchpoint matching for atomic operations (decided)

Choose A. For a retiring atomic instruction, match the architectural accesses it performs (19a–19b). Atomic loads match reads and atomic stores match writes. Read-modify-write operations match both directions except when compare-and-exchange finds unequal values, in which case it matches only reads. A write counts even if it stores the old value, as with an atomic add of zero. ATOMIC.FENCE matches neither direction.

Preserve indivisibility throughout the operation. Deliver one halt after retirement under 23q if any watchpoint matches, even when both directions or multiple watchpoints match.

### 23t — Watchpoints on faulting atomic accesses (decided)

Choose B. When an issued atomic data access raises PHYSICAL_ACCESS_FAULT, match the directions of all architectural accesses already performed by that instruction plus the failed transaction's directions (09o). A failed initial read qualifies only for read detection. A failed write after a successful read qualifies for both directions, as does a failed combined read-modify-write transaction. Exclude accesses rejected before issue, including prohibited atomic MMIO accesses (13k–13l).

Preserve indivisibility (19a). If any watchpoint matches, halt once after successful trap entry under 23r. The fault flags still describe only the failed transaction. Watchpoint matching leaves RESTARTABLE unchanged (09m).

### 23u — Bulk watchpoint halt timing (decided)

Choose B. During hardware execution of memory.copy, memory.fill or memory.init, a qualifying watchpoint match requests a halt at the next resumable progress checkpoint, including instruction completion (13t–13u). If no fault intervenes, commit progress and halt at that checkpoint before accepting an interrupt, including during single-step (23f). Multiple matches in the same interval cause one halt.

If work remains, keep PC at the bulk instruction and update the remaining operands to reflect all confirmed destination writes (13q–13w). Resume with the remaining work. At the final checkpoint, consume the operands and advance PC before halting. The first core's software emulation follows the watchpoint rules for each native instruction it executes.

### 23v — Watchpoints on faulting bulk transfers (decided)

Choose B. If a hardware bulk transfer faults before the next checkpoint (23u), retain all pending matches since entry, resumption or the most recent checkpoint. Include matches on the faulting data transaction itself. A check that rejects a transfer before issue adds no match and preserves any earlier matches. If any match exists, complete normal synchronous trap entry and halt once before executing the first handler instruction. Entry failure follows 09e–09f.

A completed source read can match even when the corresponding destination write fails. Advance saved progress only for confirmed destination writes (13v–13w). Preserve the original fault information and RESTARTABLE rules (09m). A watchpoint match does not establish that a failed transfer took effect.

### 23w — Watchpoint hit information (decided)

Choose B. On a watchpoint halt, expose the following debug state to the authorized external debugger. Keep it separate from context descriptors and trap arguments.

| Field | Meaning |
| --- | --- |
| HIT_MASK | One bit per watchpoint slot, set for every slot that matched during the interval leading to this halt |
| HIT_PC | Native PC of the instruction responsible for the first matching access |
| HIT_ADDRESS | Starting physical byte address of that access |
| HIT_SIZE | Width of that access in bytes (one byte for hardware bulk transfers under 23y) |
| HIT_READ | That access reads data |
| HIT_WRITE | That access writes data |
| HIT_ATOMIC | That access belongs to an atomic operation |
| HIT_FAULT | The watchpoint halt followed fault delivery |

Keep the first matching access's details while accumulating all matching slots through the halt. HIT_FAULT describes the halt as a whole. For example, a watched bulk source read can succeed before a later destination write faults (23v). Report the read in the first-match fields, set HIT_FAULT and retain the separate fault information for the failed write. Defer transferred-value capture and access history.

### 23x — First-match ordering (decided)

Choose A. Select the first matching access in architectural execution order for the details in 23w. Follow the copy direction in 13r for memory.copy. Within each copy iteration, the source read precedes the corresponding destination write. Treat an atomic read-modify-write as one architectural access with the applicable direction flags under 23s–23t.

Slot numbering, internal bus scheduling, cache activity and detection order do not determine priority. Include every matching slot in HIT_MASK, including multiple slots matching the same access. For example, if slot 1 matches the first source read and slot 0 matches its corresponding destination write, report the read and set both bits.

### 23y — Bulk watchpoint reporting granularity (decided)

Choose A. For watchpoint reporting, treat hardware memory.copy, memory.fill and memory.init as sequences of logical byte accesses. Apply 23x one byte at a time in transfer order. For each copied byte, consider the source read before the corresponding destination write. A backward copy visits bytes in descending order. Report the physical address of the first matching byte in HIT_ADDRESS and set HIT_SIZE to 1.

For example, an eight-byte hardware fill starting at `0x2000` that first matches at `0x2005` reports `0x2005` and size 1. Hardware may transfer multiple bytes in parallel. Halt timing and fault handling follow 23u–23v. Scalar and atomic accesses, including those executed by software emulation, retain their architectural widths.

### 23z — Data watchpoint capacity (decided)

Choose B. The first core supports at least four data watchpoints active simultaneously with at least four execution breakpoints (23h). Each watchpoint can be enabled or disabled independently and has its own physical range, read and write enables (23l–23p) and corresponding HIT_MASK bit (23w). Implementations may provide more slots. Capacity discovery is parked with 23ac.

### 23aa — Watchpoint hit encoding (decided)

Choose B. Expose the watchpoint hit record (23w–23y) to the authorized external debugger as four 64-bit words. The layout leaves internal storage and debug transport open.

| Word | Field | Meaning |
| --- | --- | --- |
| 0 | HIT_PC | Native instruction PC |
| 1 | HIT_ADDRESS | Physical starting address of the first matching access |
| 2 | HIT_INFO | Access and halt information below |
| 3 | HIT_MASK | Bit i identifies matching slot i. Unimplemented bits read as zero. This format supports up to 64 slots. |

| HIT_INFO bits | Field | Meaning |
| --- | --- | --- |
| 63–8 | RESERVED | Zero |
| 7 | ATOMIC | HIT_ATOMIC |
| 6 | FAULT | HIT_FAULT. The halt followed fault delivery. |
| 5–3 | WIDTH | Base-2 logarithm of HIT_SIZE in bytes |
| 2 | RESERVED | Zero |
| 1 | W | HIT_WRITE |
| 0 | R | HIT_READ |

R, W, WIDTH and ATOMIC use the bit positions in 09j. WIDTH describes the first matching architectural access, including code `000` for a hardware bulk byte (23y). For an eight-byte load split into four-byte reads, HIT_INFO reports width `011` even if a failed read reports `010` in INFO_1 (09n). HIT_INFO bit 6 gives no retry guarantee. Use INFO_1.RESTARTABLE under 09m.

### 23ab — Watchpoint hit record lifetime (decided)

Choose A. The four-word record (23aa) is valid only for the current watchpoint halt. Publish all four words together before acknowledging the halt. A nonzero HIT_MASK indicates validity. While invalid, all four words read as zero. Pending matches during bulk execution remain private until the halt (23u–23v).

Keep the captured record stable throughout the halt, including across repeated reads and watchpoint configuration changes. Reads have no side effects. Clear the record when the core accepts a resume or single-step request and on reset. A subsequent watchpoint halt publishes a fresh record.

### 23ac — Halted context inspection (parked)

Keep decisions 23a–23ab. Defer the remaining debugging questions, including debug capacity discovery, beyond the initial CPU design discussion.

How should an authorized debugger inspect the active context and any authoritative frozen context when their live stack values or context fields may be newer than the memory images (10l–10r, 20a)?

### Other parked debugging questions

- Which state and memory accesses should the debug interface expose? What edits, if any, should it allow?
- Which counters or traces belong on the first core? How is trusted debug access controlled, and what remains observable after a fatal fault?
- How does the external debugger discover the execution breakpoint and data watchpoint counts (23h, 23z)?

## 24 — Hardware feature discovery

### 24a — CPU feature discovery for the first core (decided)

Choose B. The first core provides a minimal hardware capability query for trusted software. It reports the ISA revision, supported architectural extensions, optional hardware acceleration and software-visible architectural limits. Keep implementation details such as pipeline depth and transparent cache sizes outside this contract.

Preserve the distinction between invalid encodings and recognized operations requiring software fallback (08r, 16e). Firmware still supplies missing floating-point and bulk operations under 18a and 03d. Peripheral and platform discovery continue under sections 11–14.

### 24b — CPU capability query interface (decided)

Choose A. Provide `CPU.INFO` as a SYSTEM instruction under the existing authority and trusted translation rules (08a–08e, 16e). It queries the executing core for one selected capability and returns one 64-bit value on the operand stack. The query requires no capability MMIO region or boot information descriptor access. See 24c for the capability selector form.

### 24c — CPU.INFO capability selector (decided)

Choose A. `CPU.INFO` consumes an i32 capability selector and replaces it with an i64 result in the same operand slot. Interpret the low 32 bits as an unsigned selector. SP is unchanged on success. The authorized Wasm system import has signature `(i32) → i64` (08b).

Assign SYSTEM selector `0x14` with the low 16 instruction bits zero (16e). The instruction word is `0xE0140000`. A nonzero low field raises ILLEGAL_INSTRUCTION under 08r, independently of the capability selector on the stack.

### 24d — Unknown capability selectors (decided)

Choose A. For every unrecognized 32-bit capability selector, a correctly encoded `CPU.INFO` retires normally and replaces the selector with i64 zero. No trap handler is required. An invalid instruction encoding still raises ILLEGAL_INSTRUCTION under 24c.

Define zero as a safe fallback for every future selector. For example, an unknown feature bitmap reports no supported features. Software cannot distinguish an unknown selector from a recognized selector returning zero by the result alone.

### 24e — Native ISA revision (decided)

Choose B. Capability selector `0` returns the native ISA revision. Bits 63–32 hold the unsigned major version and bits 31–0 hold the unsigned minor version. The first core reports version 1.0 as `0x0000000100000000`. Reserve an all-zero result for unknown or unavailable revision information (24d).

Increment the major version for incompatible architectural changes and the minor version for backward-compatible additions. Firmware can rely on a required base ISA revision when the major versions match and the reported minor version meets or exceeds the required minor version. Check required optional capabilities separately. Processor model and hardware implementation revisions are independent of the ISA revision.

### 24f — Architectural support and hardware acceleration (decided)

Choose A. The ISA revision (24e) implies mandatory base functionality. Use two separate 64-bit `CPU.INFO` bitmaps for optional features and acceleration.

| Capability selector | Name | Meaning |
| --- | --- | --- |
| `1` | ISA_FEATURES | A set bit indicates support for the corresponding optional architectural feature. Software must not rely on a feature whose bit is clear. |
| `2` | HW_ACCEL | A set bit indicates hardware support for the specified operation or group with a defined software fallback. A clear bit leaves firmware responsible for handling any required emulation (03b, 03d, 18a). |

HW_ACCEL reports hardware capabilities only. It does not indicate whether firmware has installed an emulation handler. The instruction trap rules in 08r remain unchanged.

### 24g — Initial ISA_FEATURES bitmap (decided)

Choose A. Assign bit 0 of `CPU.INFO` capability selector `1` (ISA_FEATURES) to `LINEAR_MEMORY_PAGING`. A set bit guarantees the per-memory paging contract in section 06, including TLB.FLUSH, TLB.FLUSH.SPACE and TLB.FLUSH.PAGE (06o–06q). The contiguous-only first core reports `0x0000000000000000` and reserves those SYSTEM selectors (16e).

Bits 63–1 are reserved and read as zero. Software must ignore bits it does not recognize. Assign future bits when the corresponding extension contracts are defined.

### 24h — Initial HW_ACCEL bitmap (decided)

Choose A. Capability selector `2` returns the following 64-bit HW_ACCEL bitmap. Set each bit only for complete hardware coverage of its group, including both inline and extended forms where defined (16e).

| Bit | Group | Coverage |
| --- | --- | --- |
| 0 | FP | All valid FP selectors |
| 1 | FP_SAT | All valid FP.SAT selectors |
| 2 | MEMORY_COPY | MEMORY.COPY and MEMORY.COPY.X |
| 3 | MEMORY_FILL | MEMORY.FILL and MEMORY.FILL.X |
| 4 | MEMORY_INIT | MEMORY.INIT and MEMORY.INIT.X |
| 63–5 | Reserved | Read as zero. Software ignores unrecognized bits. |

A set bit guarantees that valid operations in the group never raise UNIMPLEMENTED_INSTRUCTION. Normal results, faults and Wasm traps still apply. Leave the bit clear for partial or absent hardware coverage. Firmware must handle any required fallback under 03b, 03d and 18a. A configuration that emulates all five groups returns zero.

### 24i — Hardware limit discovery (decided)

Choose B. Report software-visible limits that can vary across compatible implementations. For ISA 1.0, the only numerical limit query is capability selector `3`, PHYS_ADDR_BITS. It returns the number of implemented low physical address bits as an unsigned i64, excluding the ordinary memory or MMIO selector in bit 63. The first core returns 40 for bits 39–0 (22c). Physical addresses remain 64 bits wide.

Use the boot memory map to identify populated physical ranges (14x–14ah). The ISA specifies fixed widths and work limits. Transparent implementation details such as the descriptor register count (05i) require no query.

## 25 — Consolidation and verification

### 25a — Operand record faults and software fallback (decided)

The primary opcode and SYSTEM selector assignments in 16e have no overlapping ranges.

Choose A. Validate the complete 32-bit instruction word first. Invalid word encodings raise ILLEGAL_INSTRUCTION. For a recognized operation without hardware support, raise UNIMPLEMENTED_INSTRUCTION before resolving the record address, reading the record or checking its contents. Preserve operands and report the raw word under 08r. Firmware uses the interrupted PC to perform the record checks and handle any resulting faults under 16c–16e. Hardware performs those checks when executing the operation directly.

For verification, `0xC4000003` encodes MEMORY.FILL.X at PC `0x1004` with its record at `0x1018`. Without hardware fill, the first trap is UNIMPLEMENTED_INSTRUCTION whether the record is inaccessible or contains reserved bits. With hardware fill, a failed record read raises PHYSICAL_ACCESS_FAULT with SOURCE `0x12`, while a readable record with nonzero upper 32 bits raises ILLEGAL_INSTRUCTION. Neither failure consumes operands or writes the destination.

### 25b — Fault source for explicit physical RAM accesses (decided)

Choose A. Assign SOURCE `0x13` in INFO_1 bits 15–8 to a failed explicit physical load or store targeting ordinary memory (09k, 13a–13c). Use the operation the core executes, regardless of the software purpose of the access. Explicit physical MMIO accesses retain `0x11`.

For verification, use the record at `0x1018` in 25a. A failed implicit hardware record read reports `0x12` at the MEMORY.FILL.X PC. If firmware uses an explicit physical load to read the same bytes during emulation, failure of that load reports `0x13` at the load's own PC. Both report the failed transaction address in INFO_0 (09j).

### 25c — Fault source for MMIO through linear memory (decided)

Choose A. Once the final physical data address resolves to MMIO under 13n, report SOURCE `0x11` for a physical data access fault through either path in 13a. Physical failures during binding lookup, descriptor access or page table traversal retain their own SOURCE codes (09k).

For verification, issue a dedicated physical load and a Wasm linear memory load of the same width to the same failing device register. Both must report SOURCE `0x11` and the same physical address in INFO_0. If the linear memory descriptor read fails instead, expect SOURCE `0x0D` and the failed descriptor transaction address.

### 25d — Scalar accesses spanning RAM and MMIO (decided)

Choose A. After applicable range, permission and translation checks succeed, reject a scalar load or store spanning ordinary memory and MMIO in either order through either path in 13a. Raise PHYSICAL_ACCESS_FAULT with SOURCE `0x11` and REASON UNSUPPORTED_OPERATION (`0x07`) before issuing either portion. Preserve the faulting PC and original operands. The access leaves memory and device state unchanged.

For verification with paging, map adjacent linear pages to RAM and MMIO. Issue an eight-byte load and store at offset `0xFFFC` with both pages accessible. Verify the fault metadata above, unchanged operands and no data reads or writes to either target. Repeat with the mappings reversed.

### 25e — Fault metadata for scalar accesses rejected before issue (decided)

Choose B. When a scalar access raises PHYSICAL_ACCESS_FAULT before any data transaction is issued, report the first offending physical byte address in INFO_0 and encode the original architectural access width in INFO_1.WIDTH (09n). For unsupported device width or alignment, report the starting physical address. For a prohibited crossing between peripherals or between ordinary memory and MMIO, report the first byte of the second region in access order (13j, 25d). Keep the device SOURCE from 25d even when the second region is RAM.

For the eight-byte access in 25d, if the second page starts at physical address `0x8000000000010000`, expect that address in INFO_0 and WIDTH `011`. If an issued four-byte transaction of a split RAM access fails, report that transaction's address and WIDTH `010` under 09j–09n.

### 25f — Access flags before issue (decided)

Choose A. When a scalar or atomic data access raises PHYSICAL_ACCESS_FAULT before any data transaction is issued, set R for a requested load, W for a requested store and both for a requested read-modify-write, including compare-and-exchange. Set ATOMIC exactly for atomic operations and clear FETCH. These flags describe the request and imply no completed access. Apply RESTARTABLE independently under 09m. Issued transactions retain the phase-specific rules in 09o.

For verification, an aligned atomic compare-and-exchange rejected on MMIO (13k) reports R = W = ATOMIC = 1 without issuing a device access. If the initial read phase of an atomic compare-and-exchange in RAM is issued and fails, expect R = ATOMIC = 1 and W = 0.

### 25g — MMIO register fault priority (decided)

Choose A. For an ordinary scalar access within one MMIO peripheral, validate the original request before any register side effects. After the preceding architectural checks, including the prohibitions in 13j–13l and 25d, report PHYSICAL_ACCESS_FAULT with the first applicable reason in this order.

1. Unsupported width — UNSUPPORTED_WIDTH (`0x05`).
2. Invalid alignment — UNSUPPORTED_ALIGNMENT (`0x06`).
3. Unmapped register offset — UNMAPPED (`0x01`).
4. Prohibited read or write direction — UNSUPPORTED_OPERATION (`0x07`).

Apply the same order through both paths in 13a. Hardware may check in parallel. For verification, a 16-bit write at CONTROLLER_BASE + 1 reports width, a 32-bit write there reports alignment, and a 32-bit write at CONTROLLER_BASE + 0x10 reports an unmapped offset (11g–11i).

### 25h — Interrupt controller state across core reset (decided)

Choose A. On the first single-core implementation, every CPU reset applies the full controller reset in 11a. Outstanding claims and latched pending edges are cleared. Firmware starts with all sources disabled and owes no completion for a pre-reset claim. Revisit controller reset scope for multicore systems.

For verification, reset the core after it claims a timer interrupt but before completion. Keep the timer line asserted across the core-only reset (12f–12g). On release, expect IN_SERVICE = 0, ENABLE = 0 and PENDING = 1 for the timer source. The boot context starts with IE = IA = 0 (14c). Verify separately that an edge input held high across reset generates no synthetic edge.

### 25i — Timer state across system reset (decided)

Choose A. Every system reset, including one requested through RESET (14j), applies the timer reset in 12g. Set COUNTER to zero, set COMPARE to `UINT64_MAX` and deassert the timer interrupt. COUNTER starts running immediately on timer reset release. Update RESET_CAUSE and RESET_REASON under 14k–14m. A core-only reset preserves those registers and leaves the timer running with its existing COMPARE value.

For verification, assert the timer interrupt with an expired deadline, then request a system reset. Check the reset values at reset, verify counting resumes on release and confirm the old deadline produces no pending timer interrupt. The first firmware read may already see a nonzero COUNTER. Compare with the core-only reset case in 25h.

### 25j — Frozen context across CPU reset (decided)

Choose A. Both core-only and system resets discard any authoritative frozen context and invalidate its captured CCP before boot. Reset requires no CONTEXT.SAVE, stack writeback or physical zeroing of the bank. No pre-reset save obligation survives. Platform memory retention rules govern previously completed writes.

For verification, reset during an interrupt handler before CONTEXT.SAVE. Supply a valid boot descriptor at the former frozen CCP with a different PC. Verify that boot uses the descriptor's PC, that CONTEXT.SAVE with no new frozen context performs no writes and that later restores cannot reactivate the discarded context (10p, 10r, 14a).

### 25k — Boot image visibility after reset (decided)

Choose A. Both core-only and system resets establish a synchronization boundary for instruction fetches and PC-relative operand-record reads. From the first fetch, the core must observe the boot image the platform made visible before reset release. Discard stale cached or prefetched bytes and prevent pre-reset reads from reintroducing them. Boot requires no initial `CODE.SYNC`. Subsequent runtime publication still follows 22d–22e.

For verification, replace the entry instruction and its operand record at reused physical addresses while the core is held in reset. Use a new `CONST.X` referencing a changed record and verify the first instruction pushes the new value. Repeat for both reset types, including a delayed pre-reset read response where supported.

### 25l — Boot data visibility after reset (decided)

Choose A. Both core-only and system resets automatically synchronize data that the platform makes visible before reset release. Starting with the first boot descriptor read, the core must observe the published boot context, initial stack contents, boot information and startup metadata, including module contexts, function descriptors and resource bindings (14a–14e). No firmware synchronization is required for this handoff.

Invalidate stale stack and descriptor state and prevent cached data or delayed pre-reset reads from supplying stale values. This guarantee applies even when physical addresses and MCP are reused. Runtime updates continue to follow sections 20 and 22.

For verification, replace the boot descriptor, initial argument and a startup function descriptor at reused addresses while the core is held in reset. Keep the same MCP. Verify the new entry PC, boot information pointer and call target under both reset types, including delayed pre-reset read responses where supported.

### 25m — Outstanding CPU writes across reset (decided)

Choose B. Both core-only and system resets may discard buffered CPU writes to RAM and dirty cache contents. Software cannot rely on their persistence across reset. Before reusing any affected physical range, the CPU and platform must complete, cancel or contain outstanding transactions so that no pre-reset CPU write or delayed writeback can modify the repurposed bytes. This applies before initializing boot code or data (25k–25l).

Completed writes remain subject to platform memory retention. Preserve RAM and MMIO ordering (13e–13f), device access completion (21d) and reset cause and reason retention (14k–14m).

For verification, delay a CPU write, reset the core and reuse its destination for a boot descriptor. Verify that the old write cannot alter the new descriptor during initialization or after release. Repeat with a dirty cache line where supported and with both reset types.

### 25n — DMA across reset (decided)

Choose A. On the first single-core platform, complete or cancel all pre-reset DMA transfers before releasing the CPU from either core-only or system reset. This includes transfers confined to reserved buffers. Before reusing an affected range, ensure outstanding DMA transactions can no longer read or modify the repurposed bytes (22b). Resolve outstanding MMIO requests that could initiate DMA before declaring DMA stopped (25o). Stopping new requests alone is insufficient. This rule applies to DMA-capable devices and requires no dedicated DMA controller.

For verification, reset during a DMA transfer with a delayed write. Reuse the destination for boot data only after the old transaction has completed or been safely cancelled. Verify that no pre-reset DMA resumes after reset release. Repeat for both reset types.

### 25o — Outstanding MMIO requests across reset (decided)

Choose A. Before releasing the CPU from either core-only or system reset, complete, cancel or safely contain every outstanding pre-reset MMIO read and write through either path in 13a. No such request may initiate a device access after release. Discard stale responses so they cannot satisfy or fault a post-reset access. Effects already produced follow the device's reset rules. Completion of a request remains distinct from completion of the work it triggered (13e, 21d).

Resolve requests capable of starting DMA before the final DMA shutdown check (25n). For verification, delay a DMA start write across reset assertion. If it completes, stop or complete the resulting transfer before release. If cancelled or contained, verify it cannot start the device later. Repeat with a delayed FIFO read and verify that no stale response is delivered to the new boot.

### 25p — Reserved STATUS bits (decided)

Choose A. Require STATUS bits 63–2 to be zero on all incoming contexts. Write zero to those bits on every context save. Reject violations before installing state (09d). For explicit loads, raise INVALID_CONTEXT with reason `0x0B` subject to 09h. A structurally invalid trap or interrupt handler descriptor causes FATAL_REASON `0x05` (09f). A structurally invalid boot descriptor causes FATAL_REASON `0x0A` (14b).

Verify bits 2 and 63 individually on otherwise valid descriptors. For an explicit load with both a prohibited IA transition and a reserved bit set, expect reason `0x0A` under the lowest-numbered reason rule (09h).

### 25q — Reserved context descriptor words (decided)

Choose A. Software must initialize the reserved words at offsets `0x60`, `0x68`, `0x70` and `0x78` to zero in every universal context descriptor and keep them reserved for future extensions. Hardware ignores their contents on all context loads and preserves the bytes already in the destination on every save. Only the first 96 bytes carry architectural state (08j). Reserved STATUS bits still require validation under 25p.

For verification, inject distinct nonzero test patterns into the reserved words of otherwise valid source and destination descriptors. Check that loading succeeds and saving leaves the destination patterns unchanged.

### 25r — Trap handler function entry (decided)

Choose A. For both synchronous traps and asynchronous interrupts, the TCP-selected descriptor supplies the PC of a trusted entry stub and its module instance (08o). Let S be the descriptor's incoming SP. Hardware checks space for the four arguments before writing them at S through S + 31 in 08n order. On successful entry SP = S + 32. FP and CSP retain their incoming descriptor values. Entry allocates no call record.

The stub executes `CALL LOCAL trap_handler`. This ordinary call checks the full operand frame at S, counting the four parameters once, and requires 24 bytes of call stack space (04f.2, 04h). On success it pushes the return record, sets FP = S and transfers to the function with SP = S + 32. After the handler returns, the stub executes CONTEXT.RESTORE (09a, 25s). No new context fields are required.

For verification, 24 available operand bytes at entry cause FATAL_REASON `0x06` before argument delivery. With 32 available bytes and no call stack space, entry succeeds and the stub's call raises STACK_OVERFLOW at the call PC with INFO_1 = 24. The arguments remain in place. Apply normal nested trap delivery through the installed TCP, including the fatal-state rule for TCP = 0 (09q).

### 25s — Return from the handler function (decided)

Choose A. The trusted handler has signature `(i64, i64, i64, i64) → i64`. It receives INTERRUPTED_CCP, CAUSE, INFO_0 and INFO_1 in that order (08n) and returns the physical descriptor address of the context to resume. The trusted stub executes two instructions.

```text
CALL LOCAL trap_handler
CONTEXT.RESTORE
```

An ordinary one-result return restores the stub's FP, MCP and call stack, places the selected pointer at S (25r) and sets SP = S + 8 (04s). The handler context stays active until CONTEXT.RESTORE succeeds. Apply normal target validation, frozen-context rules and IA transitions (09a–09h, 10n–10t). Neither instruction completes an interrupt claim (10u).

For verification, return INTERRUPTED_CCP from an asynchronous handler and resume the authoritative frozen thread without a descriptor read (10r). In a separate run, return a different valid thread descriptor without first saving the frozen thread. Expect CONTEXT_SAVE_REQUIRED at the stub's CONTEXT.RESTORE with the target pointer preserved (10o). Verify the alternate thread can be selected after a successful CONTEXT.SAVE.

### 25t — Switching to the frozen context (decided)

Choose B. After the address checks in 09c, if CONTEXT.SWITCH targets the captured CCP of an authoritative frozen context, raise CONTEXT_SAVE_REQUIRED (10o) before reading the stale target descriptor, consuming the operand or committing the outgoing switch save. Preserve the frozen context. This applies even after a failed CONTEXT.SAVE (10q). After successful materialization, use ordinary memory-based switch validation and transfer rules. Direct frozen-bank reactivation remains exclusive to CONTEXT.RESTORE (10r).

For verification, target the frozen CCP with a stale descriptor in memory. Expect cause `0x0051` with INFO_0 and INFO_1 both equal to the frozen CCP. Verify that CONTEXT.RESTORE can still resume the frozen thread directly. In a separate run, successfully save the frozen thread and retry CONTEXT.SWITCH against its updated memory image.

### 25u — Target validation and missing save priority (decided)

Choose A. For CONTEXT.RESTORE and CONTEXT.SWITCH, apply the address checks in 09c first. If the address matches the authoritative frozen CCP, follow 10r or 25t without reading that descriptor. Otherwise read and structurally validate the target before enforcing 10n. A required target read failure follows 09i. A structural failure raises INVALID_CONTEXT under 09g–09h. Both take priority over CONTEXT_SAVE_REQUIRED.

For verification with an authoritative frozen thread, select a different aligned descriptor with IA = 0 and a misaligned PC. Expect INVALID_CONTEXT with reason `0x02`. Correct only the PC in an otherwise valid descriptor and expect CONTEXT_SAVE_REQUIRED. In both cases preserve the target operand and frozen state and commit no outgoing switch save. Verify that restoring a valid suspended IA = 1 handler leaves the frozen thread intact.

### 25v — Descriptor read failure and structural fault priority (decided)

Choose A. Keep the address checks and frozen-CCP rules in 25u. Whenever the core loads a universal context descriptor from memory, a failure reading any defined field at offsets `0x00`–`0x5F` takes priority over structural errors in the field values. Hardware may check fields in parallel with reads. Report a structural error only after all 96 defined bytes have been read successfully. Exclude the reserved words under 25q.

For verification, use an aligned descriptor with a misaligned PC and a failed STATUS read at offset `0x58`. Expect PHYSICAL_ACCESS_FAULT with SOURCE `0x10` for an explicit load, FATAL_REASON `0x04` for trap or interrupt entry and FATAL_REASON `0x09` for boot. With the read restored and only the PC invalid, expect INVALID_CONTEXT reason `0x02`, FATAL_REASON `0x05` and FATAL_REASON `0x0A`, respectively.

### 25w — Multiple descriptor read failures (decided)

Choose A. For CONTEXT.RESTORE and CONTEXT.SWITCH, report the failed target descriptor read with the lowest starting physical address, regardless of response order. Use that transaction's address, width and failure reason together with SOURCE `0x10` (09j–09o). Parallel reads are permitted. A failure can be reported once all required lower-address reads have succeeded.

For verification, inject MEMORY_ERROR at descriptor offset `0x08` and TIMEOUT at `0x58` using separate eight-byte reads. Return the timeout first. Expect INFO_0 equal to the descriptor base plus 8, REASON `0x08` and WIDTH `011`. Reverse the response order and expect the same result.

### 25x — Outgoing context save failure (decided)

Choose A. If the outgoing save fails after CONTEXT.SWITCH validates its target, leave the original context active and attempt normal PHYSICAL_ACCESS_FAULT delivery (09i–09o). Preserve the faulting PC, original SP and target operand. Do not install the target. The incomplete switch image never becomes authoritative. Apply RESTARTABLE independently under 09m.

Trap entry saves the pre-switch state at the same CCP (08k). A successful trap save must supersede all partial switch writes, including delayed writes, and make both interrupted stacks current (20a). If trap entry cannot safely complete, follow 09e–09f and 09q without recursive trap delivery.

For verification, inject a transient descriptor write failure after the switch has written its continuation PC. Verify that the trap save replaces it with the faulting PC and preserves the target pointer at the original stack top. Repeat with a persistent descriptor write failure during trap entry and expect FATAL_REASON `0x02`.

### 25y — Multiple context save failures (decided)

Choose A. For one explicit CONTEXT.SWITCH or CONTEXT.SAVE, select the failed write with the lowest starting physical address across all issued descriptor, operand stack and call stack writes, regardless of response order. Report its address, SOURCE, WIDTH and REASON together under 09j–09o. Hardware need not issue further writes after detecting failure. Assess RESTARTABLE across the entire save (09m). Preserve the recovery and fatal-state rules in 10q and 25x.

For verification, fail an eight-byte operand stack write at `0x1000` with BUS_ERROR, a call stack write at `0x2000` with TIMEOUT and a descriptor write at `0x3000` with MEMORY_ERROR. With all three issued and trap delivery successful, expect INFO_0 = `0x1000`, SOURCE `0x02`, WIDTH `011` and REASON `0x03` in every response order.

### 25z — Call stack underflow on return (decided)

Choose B. Reuse INVALID_STACK_BOUNDS for a return without a complete 24-byte caller record (04h, 08x.2). Keep the structural checks in 09d unchanged. The bootstrap stub can start with an empty call stack and create its first record with CALL (14e).

For verification, exercise all three return encodings with 0, 8 and 16 bytes available and otherwise valid inputs. Expect cause `0x0031` at the return PC with no caller record read or stack changes. With exactly 24 bytes and a valid record, verify that the return succeeds and leaves CSP = CSB.

### 25aa — Tail calls without a return record (decided)

Choose A. Rely on trusted translation for both direct and expanded tail calls (04h, 20m). Check for a complete caller record only when a return attempts to pop it (08x.2).

For verification, start with CSP = CSB and an otherwise valid target with enough operand stack space. Exercise both TAIL_CALL and the expanded sequence. Each must enter the target with CSP unchanged. A subsequent RETURN 0 must raise INVALID_STACK_BOUNDS at the return PC.

### 25ab — First-core conformance testing (deferred)

Choose a testing approach during implementation planning. Options include a reference emulator, directed tests with independently calculated results, or an incremental combination of both. No approach has been selected.

### Remaining consolidation and verification work (deferred)

- Reconcile the opcode table, architectural state, descriptor layouts, fault priorities and reset invariants. Flag contradictions for individual decisions.
- Draw a conceptual CPU block diagram showing architectural state and interfaces. Trace a translated Wasm function through fetch, stack effects, a call, memory access and return. Include interrupt entry and resumption plus a fault and retry example.
- Define conformance tests for instruction families, encoding boundaries, stack capacity, address overflow, cross-page faults, atomicity, context transitions and startup. Identify tests specific to later implementations.
- Finish with a readable CPU specification, first-core feature checklist and implementation milestones. Separate platform ABI and toolchain notes from hardware requirements.
