# C1 translator

Turn validated Wasm into an owned C1 `Image`, without executing guest code.
`translate(&wasm)` enables the default DIV, FP and BULK capabilities;
`translate_with_features(&wasm, mask)` selects a target and rejects requirements
it cannot satisfy. The host decides whether to seal and run the resulting image.

## Follow a translation

1. `lib.rs` validates the entire module with a fixed wasmparser feature allowlist.
   `resources.rs` collects bounded memories, tables, globals and initializers.
2. `control.rs` turns structured labels into jumps and places carried values only
   on taken edges. Ordinary calls, recursion, direct tail calls and multi-value
   results retain their Wasm stack behavior.
3. `indirect.rs` reads a table entry once and checks its signature. `call_indirect`
   calls the selected function; `return_call_indirect` reuses the caller's
   frame instead. `division.rs`, `bulk.rs` and
   `soft_float.rs` supply portable helpers when their native features are absent.
4. The emitter places aligned literal records and validates every final encoding,
   including record presence, padding and feature requirements. Locals are zeroed;
   reserve-only allocation is rejected because this producer has no initialization
   proof for it.

Ordinary translations retain function names, original byte offsets and readable Wasm
operators, including erased and dead operations. Each emitted word has an origin
or is marked synthetic. Frame metadata includes private scratch locals and
conservative operand peaks. Debug metadata never controls execution.

## Choose a translation path

Normal translation rejects imports. The host can choose one of the explicit alternatives.
Run these commands from the repository root. Replace `run` immediately after
`--` with `disasm` to see the instructions. `verify` is for the normal path only.

**System imports.** The allowlist admits exact names and signatures in module `c1`. Checked
requests lower to checked C1 operations. The [First Boot demo](../../os/first-boot/README.md)
uses four separate runtime imports: `context_switch(i64) -> i32`,
`irq_schedule() -> i32`, `device_write32(i64, i64, i32) -> i32`, and
`device_write64(i64, i64, i64) -> i32`. Like those imports, `context_yield() -> i32`
emits a fixed native word (`YIELD`, `0xe0310000`) and retains its status.
`grant_issue_handle(i64, i64, i64, i64, i32) -> i64` takes memory, first page,
page count, recipient, and rights in that order. It emits the checked grant
request (`0xe0300040`) and drops only the status, returning the handle unchanged,
including zero. The browser's checked-request presets do not admit these runtime
imports; each name must be explicitly allowed. The guest cannot supply an opcode.
All declarations must match, even if unused. The translator rejects re-exporting
the import, taking its reference or tail-calling it. These modules cannot use a
start function or indirect calls.

```sh
cargo run --locked -p c1-lab -- run --system domain examples/domain.wat run '$launch'
cargo run --locked -p c1-lab -- run --system denied examples/domain.wat run '$launch'
```

The WAT calls `domain_create_checked` twice. With the grant, expect a nonzero
domain ID, success `0`, then `0, 1` for the spent launch. Without it, both
requests return `0, 1`. The [Rust example](../../examples/domain.rs) calls
`domain_create`, which drops the status and returns the ID or zero. The
[other lab presets](../../docs/contracts.md#a-system-request) let you try delegation,
retirement and refusal. The [full translator ABI](src/system.rs) covers
the [checked requests](../../DRAFT2-ISA.md#63-protected-operation-abi--proposed-packing).
Approval to emit an instruction never supplies the caller's runtime authority.

**Board shared-memory apps.** The explicit
`c1_translate::board::translate(bytes: &[u8], features: u64) -> anyhow::Result<c1_isa::Image>`
entry point accepts binary Wasm (encode WAT first). It validates the original bytes
before board admission and lowers directly, without rewriting indices, names or
source offsets. The normal and system-import entry points still reject memory imports.

The bounded board contract is:

- Exactly one non-thread-shared, ordinary 64-KiB-page Memory32: either
  `(import "board" "memory" (memory 2 2))`, or a definition `(memory 2 2)` /
  `(memory 2)` for editing. Imported limits and names must match exactly.
- At most one optional `(import "c1" "context_yield" (func (result i32)))`.
  It emits native `YIELD`, not a host callback. No other imports are admitted;
  the existing system ABI rules forbid reexport, reference and tail-call escapes.
- No starts, tables/elements, active or passive data (even empty segments),
  threads/atomics, Memory64 or custom page sizes. Other normal translator limits
  and unsupported-operation checks remain in force.
- Native `memory.copy` / `memory.fill` require BULK. Without BULK they are rejected,
  including unreachable sites: their owned-only software fallback is not safe on
  external mappings. Images requiring owned-only memory/table helpers are rejected.

**Instantiation is a separate trusted obligation.** Both memory declaration forms
must be bound to the actual separate ownership-backed board resource using
`Machine::provision_mapped`. Do not instantiate these images with private owned
memory, copy bytes between guest memories, or interpret Wasm's `shared` flag as
board ownership. The returned `Image` describes memory slot 0 but does not carry a
runtime mapping or enforce that host choice. The parent must supply/check backing,
rights and lifetimes at instantiation; translation neither creates a resource nor
grants access. The parent integration owns live sharing/revocation tests.

**Ordinary imports.** The host selects one Wasm provider by name. Here the
provider doubles `6` and the caller adds one, returning `13`.

```sh
cargo run --locked -p c1-lab -- run --link arithmetic examples/provider.wat examples/import.wat run 6
```

[`link::translate_linked`](src/link.rs) checks names and signatures and combines
the modules before lowering. The provider can call its own numeric functions
but cannot have imports, memory, tables, globals or a start function. This is
static composition, not a general host interface or a cross-domain call.

**Relaxed SIMD experiment.** Draft 2 excludes vector instructions. The separate
[`relaxed`](src/relaxed.rs) path expands a small straight-line subset into scalar
Wasm and runs the result on C1. This example selects lanes from both inputs:

```sh
cargo run --locked -p c1-lab -- run --relaxed examples/relaxed.wat run 9 7
```

Expect `9, 7`. The four integer `relaxed_laneselect` widths use bit selection.
`i8x16.relaxed_swizzle` returns zero for out-of-range indices. Functions need
scalar interfaces. Neither this experiment nor the linker preserves original
Wasm offsets: their listings refer to the generated module.

## Native and portable paths

The native path covers scalar integers, FP and conversions; Memory32/64 and
multiple memories; scalar accesses, all 63 atomic data variants and fence;
fill/copy/init; Table32/64 declarations, references and table get/set/size;
active and passive segments, function exports and a start function index.
Constants retain their bits and reinterpretations need no instruction.

| Missing feature | Portable lowering |
| --- | --- |
| DIV | All signed/unsigned i32/i64 division and remainder forms, with native arithmetic trap diagnostics. |
| FP | Sign operations, comparisons, min/max, integral rounding, trapping and saturating float-to-integer conversions, and all eight integer-to-float conversions. |
| BULK | `memory.fill` and `memory.copy` on private owned memories only. `memory.init` still requires BULK. |

Each reachable helper site gets a private ordinary function and keeps its own
Wasm origin, including prologue and trap words. Helpers consume call frames and
operand capacity, remain interruptible, and can fail call admission where one
native instruction would fit. They do not promise native PCs, instruction counts,
stack snapshots or restart granularity. Unreachable operations add no helpers or
feature requirements.

Software FP preserves payload bits for sign operations, treats NaNs as unordered
in comparisons, and handles signed zeros in min/max and rounding. Min/max and
rounding canonicalize NaNs; `nearest` ties to even. Conversions check the truncated
magnitude, accept signed minima and unsigned negative fractions above -1, and
either trap with cause `0012` and native diagnostics or saturate, mapping NaN to
zero. The implementation emits integer instructions rather than executing host FP.

## Explicit limits

**Remaining gaps.** The translator rejects Wasm atomic wait/notify, `data.drop`,
`elem.drop` and `table.init`. Without native FP it still rejects floating-point
add/sub/mul/div/sqrt and demote/promote. The normal path also excludes SIMD,
GC, typed function references, exceptions, extended constant expressions,
shared globals/tables and custom page sizes.

**Tables and growth.** `table.fill` and `table.copy` check whole ranges before
writing, then use scalar loops over private, unexported tables. Overlap preserves
the original entries. Images using these helpers reject shared bindings. A zero
delta to `memory.grow` or `table.grow` returns the current size. The bounded
allocator refuses positive growth with the width-correct all-ones result.

**Indirect dispatch is single-instance only.** The trusted instantiator must keep
references local: zero is null and function index `f` is represented by `f + 1`.
Do not inject raw integers or foreign references through arguments or tables.
There is no cross-instance identity or lifetime protocol. Dispatch captures one
`TABLE.GET` result, so later invocations see mutations without rereading an entry
mid-dispatch. Bounds/null/signature traps (`0040`/`0041`/`0042`) report the attempted
unsigned element index and local table index. A structural-signature index limits
each linear search to compatible functions, with 250,000 candidate arms across
the module. Sites use one scratch local shared with `br_table` and at most two
extra operand slots; a site without candidates has no normal continuation.

**Software bulk requires owned memory.** Shared or exported operands are rejected.
The instantiator must supply stable private ordinary RAM with a byte extent
representable in `u64`, no aliases within a memory and disjoint backing across
memories. The CPU's bounded owned-memory mode supplies this layout; externally
mapped, shared or grant-backed memory does not satisfy the fallback contract.
Wasm validation cannot prove the backing layout.

Bulk helpers preflight logical ranges before any data access, source first for
copy. Empty ranges allow one-past-end and perform no data or permission access.
Rightward overlap in the same memory copies backward; nonempty identical ranges
still load and store. A bad range leaves memory untouched. A later byte access can fault after earlier
stores have completed. The fault points to that access, not the start of the Wasm
operation. The helper does not make the copy atomic or guarantee a retry.

| Resource | Translation cap |
| --- | --- |
| Input | 16 MiB |
| Types / original functions | 100,000 each |
| Aggregate function parameter/result slots | 1,000,000 |
| Additional locals per function, including scratch | 100,000 |
| Wasm operators / native words | 1,000,000 / 4,000,000 |
| Explicit `br_table` labels | 100,000 |
| Memories / tables | 256 each |
| Aggregate initial memory | 4,096 pages of 64 KiB (256 MiB) |
| Aggregate initial table entries | 1,000,000 |

Active segments must fit initial resources. Appended helpers count toward the
native-word cap; nonrepresentable record or branch displacements fail. wasmparser
validation limits also apply.

## Read and verify

```sh
cargo doc -p c1-translate --no-deps --document-private-items --locked
cargo test -p c1-translate --locked
cargo clippy -p c1-translate --all-targets --locked -- -D warnings
```

The rustc fixture needs `rustc` with the `wasm32-unknown-unknown` target. Tests cover
validation and publication, structured control, atomic/resource encodings,
indirect dispatch, expansion budgets and debug mappings. Portable-path tests run
native and featureless images on the actual C1 CPU, checking results, trap
diagnostics, frame peaks, admission boundaries, overlap and numeric edge cases.
These are not exhaustive IEEE proofs or complete CPU fault/ordering conformance
tests.