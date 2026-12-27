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
3. `indirect.rs` lowers `call_indirect` to one table lookup followed by compatible
   local-function comparisons and direct calls. `division.rs`, `bulk.rs` and
   `soft_float.rs` supply portable helpers when their native features are absent.
4. The emitter places aligned literal records and validates every final encoding,
   including record presence, padding and feature requirements. Locals are zeroed;
   reserve-only allocation is rejected because this producer has no initialization
   proof for it.

Source mappings retain function names, original byte offsets and readable Wasm
operators, including erased and dead operations. Each emitted word has an origin
or is marked synthetic. Frame metadata includes private scratch locals and
conservative operand peaks. Debug metadata never controls execution.

## Native and portable paths

The native path covers scalar integers, FP and conversions; Memory32/64 and
multiple memories; scalar accesses, all 63 atomic data variants and fence;
fill/copy/init; Table32/64 declarations, references and table get/set/size;
active and passive segments, function exports and a start function index.
Constants retain their bits and reinterpretations need no instruction.

| Missing feature | Portable lowering |
| --- | --- |
| DIV | All signed/unsigned i32/i64 division and remainder forms, with native arithmetic trap diagnostics. |
| FP | f32/f64 sign operations, comparisons, min/max, integral rounding and all trapping/saturating float-to-integer conversions. |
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

**Unsupported inputs.** Imports, indirect tail calls, SIMD, GC, typed function
references, exceptions, extended constant expressions, shared globals/tables,
custom page sizes, atomic wait/notify, segment drop and table bulk/growth are
rejected. Without FP, reachable add/sub/mul/div/sqrt, integer-to-float conversions,
demote and promote are also rejected. `memory.grow 0` returns current pages;
positive growth always returns the width-correct failure value without mutation.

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