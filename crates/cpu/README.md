# C1 native CPU harness

`Cpu::new(image, export, args)` instantiates owned resources, starts the optional
start function, then enters the requested export. Each `step()` executes one
native C1 word or one progressive bulk quantum. `result` is harness-only root
result capture. There is no Wasm decoder, Wasm interpreter, or Wasm dependency
(including dev dependencies) in this crate. Numeric execution uses
`c1_isa::numeric`, not debug/source metadata.

## Implemented execution surface

- Whole-word/feature validation before records or inputs; checked PC-relative
  record extents; physical record/fetch faults with suppressed physical address.
- Constants, selection, numeric groups, conditional/unconditional branches,
  locals, zero/reserve, counted drops and overlap-safe bounded moves, including
  extended forms. Reserve uses safe zeroed host storage; admitted code must still
  obey the architecture's initialization-before-observation proof.
- Private ordinary call frames, in-place arguments, initialization at callee
  entry, exact operand/control byte preflight, ordinary/placed returns, root
  return and start ordering. Local and configured STACK calls; tail preflight,
  exact checked pair matching, frame reuse and bounded placement of large arities.
- Direct/indirect globals, translated width/byte-offset semantics, table accesses,
  table/memory size, separately backed capacity and restricted size publication.
- All 23 scalar memory shapes and all 63 atomic variants, inline and extended;
  natural atomic alignment, narrow wrap/zero extension and compare-exchange.
  Each owned-memory atomic is one uninterrupted simulator step. FENCE uses a
  sequentially consistent host fence.
- All six progressive FILL/COPY/INIT forms, complete logical preflight,
  source-before-destination stages, zero-length endpoints, low-byte fill,
  overlap-safe backward copy, at most 256 bytes per quantum and page boundaries.
  Faults preserve prior committed quanta and remaining operand progress.
- Precise arithmetic/trap diagnostics, breakpoint/unreachable, feature rejection,
  binding permissions, ascending per-page checks, unmapped and revoked pages.
- CPU.INFO. Other SYSTEM forms are **not** synthesized or silently successful.

## Trusted integration APIs

- `Cpu::with_config` supplies features, independent resident operand/control
  capacities, local protected function bindings, indirect global bindings,
  memory policy and backed table capacities. This is trusted provisioning, not
  an instruction or a guest-accessible bound setter.
- A function binding indexes a local function. Its pair representation is a
  simulator handle plus the single instance identity; it is not a host pointer.
  A global binding maps its translated binding offset to an authoritative value
  offset in this instance. No binding follows arbitrary guest/global bits.
- `step_word(word)` executes an already-fetched native word at the current PC,
  still enforcing decode and record checks. A platform adapter must establish
  fetch authority, sealed image association and eligible execution before use.
  It may intercept SYSTEM words through its protected services rather than
  using the core's explicit illegal-instruction result for unsupported services.
- `drop_data_segment(index)` is a trusted runtime adapter for per-instance
  effective segment length. It is not a new native opcode.
- `MemoryPolicy` defaults to R/W and accessible pages. Overrides model binding
  rights, page rights, holes and revocation; physical backing remains owned dense
  host memory. `trusted_table_growth` is only for admitted sealed growth code.

## Explicit limits and trust boundary

This implements the **single-instance development Image contract**, not the
entire protected platform. The public PC/stack/global/memory fields are the lab's
inspection interface; they must not be exposed to production guest code or an
untrusted scheduler. `Image` is assumed to be the approved sealed product of
validation/translation. Static types, reference provenance/non-forgeability,
legal trusted-template entry paths, local liveness and promised stack peaks are
admission obligations. Raw-word tests intentionally exercise dynamic checks;
they do not turn this API into a native-image admission verifier.

No cross-image/MCP call binding, shared storage across Cpu objects, hidden memory
aliases, general radix walker, physical bus/device fault injection, protected
context/IRQ scheduling, authority/lifetime management, or wait/notify service is
implemented here. Those require the separate platform adapter. Dense independent
memories cannot represent hidden aliases, so the native copy strategy is only
used in the model where it preserves original source semantics. Do not claim
cross-core atomic ordering merely from this single-core harness's atomic steps.

Default operand capacity is 1 MiB and control capacity 24 KiB. Owned linear
memory allocation is capped at 256 MiB per instance; table capacity at one million
entries per table. These are simulator resource limits, not ISA limits. Memory64
address arithmetic is checked even though backing cannot approach its full
architectural range. Unsupported SYSTEM execution faults; it is never emulated
by executing Wasm or injecting a host result.

## Verification

Tests use independently constructed raw words and record maps, not the
translator's encoder. They cover every scalar and atomic shape (both forms),
large-arity tail placement, simultaneous stack deficits, exact tail identity,
start ordering, numeric traps, width-preserving globals, table publication,
feature gating, physical record/fetch failures, address/PC/record overflow,
permissions/alignment/bounds ordering, split-store all-page preflight, bulk
progress/faults/overlap and per-instance segment drops.

Commands:

```sh
cargo test -p c1-cpu --locked
cargo clippy -p c1-cpu --all-targets --locked -- -D warnings
cargo fmt -p c1-cpu -- --check
cargo test -p c1-lab --test pipeline --locked
cargo tree -p c1-cpu --locked
```

Core feature slices were added using failing raw-image tests followed by passing
implementation. Additional shape matrices exercise the implemented families.
The separate numeric crate supplies the detailed numeric selector conformance
suite. No commits were made and CPU work is confined to this package.
