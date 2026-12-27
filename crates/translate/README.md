# C1 translator

`translate(&wasm)` validates with a fixed wasmparser feature allowlist, then returns the owned C1 `Image` from `docs/contracts.md`. `translate_with_features(&wasm, mask)` additionally rejects any emitted optional instruction unavailable on that target. Default capabilities are DIV, FP and BULK. No guest Wasm is executed during translation and no execution decision uses debug metadata. The image is ready for trusted publication; this crate does not implement a platform sealing service.

## Implemented

- Scalar integer/FP/conversion instructions, bit-preserving constants and erased reinterpretations; inline and separate aligned literal records.
- With `DIV` disabled, `translate_with_features` lowers signed and unsigned i32/i64 division and remainder to private C1 functions. The helpers preserve the source operation's debug origin and raise the same arithmetic traps as native execution.
- Direct calls, recursion, direct tail preflight/placement, zeroed locals, globals, multi-value returns and blocks/loops/ifs. Taken branch cleanup preserves ordered label values; `br_table` evaluates its selector once in a private scratch local. Moves are bounded to 32 slots, including extended depths.
- Memory32/64, multiple memories, scalar accesses, all 63 atomic data variants and fence, native fill/copy/init, active data and passive data storage. Table32/64 declarations, active/passive elements, basic references and table get/set/size. Start index and function exports.
- Function names, absolute original Wasm byte offsets, readable WAT operators including structured/erased/dead instructions, and one origin per native word. Synthetic local initialization has no origin. L includes scratch locals; T is a conservative validated operand peak including lowering temporaries.

## Explicit limits

Imports, indirect calls, SIMD, GC, typed function references, exceptions, extended constant expressions, shared globals/tables, custom page sizes, atomic wait/notify, data/element drop and table bulk/growth are rejected before publishing an image. Operations that require missing FP or BULK features are rejected; only DIV has a software fallback. `memory.grow 0` returns current pages; every positive request returns the width-correct failure value without modifying memory, a permitted bounded-allocation policy.

Limits: 16 MiB input; 100,000 types and functions; 1,000,000 aggregate function parameter/result slots; 100,000 additional locals per function; 1,000,000 Wasm operators; 4,000,000 native words; 100,000 explicit br_table labels; 256 memories and tables each; 4,096 aggregate initial memory pages (256 MiB); 1,000,000 aggregate initial table entries. Active segments must fit initial resources. Nonrepresentable displacements fail; the native-code cap keeps branches in S24 range. Other wasmparser validation limits also apply.

## Verification

Run `cargo test -p c1-translate --locked` and `cargo clippy -p c1-translate --all-targets --locked -- -D warnings`. The rustc test requires `rustc` and its `wasm32-unknown-unknown` target. It compiles a real no_std loop/call/join fixture at optimization levels 0 and 1 and executes both translations in a small independent native-word test interpreter. Control tests execute recursion, tail calls, loop parameters, branch tables, cleanup and 70-result placement with extended depths. Resource tests verify every atomic variant in inline and extended form, plus bulk/scalar encodings and initializers. Admission tests exercise malformed input, unsupported features, resource amplification, target masks and debug mappings. These are translator tests, not complete CPU fault/atomic-ordering conformance tests.
