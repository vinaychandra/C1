# C1 Lab

Compile a Rust snippet, inspect the resulting WebAssembly and step a software CPU through the actual 32-bit words of [Draft 2 candidate C1](DRAFT2-ISA.md). This is an instruction-level development model, not a timing model, a production security boundary or a frozen ABI.

## Try it

From the repository root with Rust 1.88+ and rustup:

```sh
rustup target add wasm32-unknown-unknown
cargo run --locked -p c1-lab -- serve
```

Open **http://127.0.0.1:7321/** and choose **Compile**. With the default sum and argument `8`, **Run** returns `36`. Click a gutter to break before a native instruction. **Reset** starts a new instance. The local server holds one active program; compiling in another tab replaces it.

### Stepping and inspection

Each pane has **Step into**, **Step over** and **Step out**. All three drive one CPU: choose a pane for the next mapped Rust line, Wasm operation or native C1 step. **Over** runs nested calls without stopping inside them unless a breakpoint, fault or execution limit intervenes. **Out** returns to the caller and is disabled at the root.

Try **Rust · function call**. Compile, then use Source **Step into** to enter `double`. Use **Step out** to return. Reset and try Source **Step over** to reach the same line without entering the helper.

Try **WAT · indirect call** with `6, 0` or `6, 1`: the same table lookup selects `double` or `square`, then adds one. Indices `2`, `3` and `4` exercise a null entry, a signature mismatch and an out-of-bounds index. If Node reports the same trap message for two cases, **Verify** reports that distinction as unavailable rather than guessing.

Hover or focus a Wasm or C1 row for its meaning, stack effect and corresponding code. Function headings show signatures; calls identify their targets. Hover registers, stack slots, globals and memory bytes for details. The integer and float readings interpret the same bits, not inferred Rust types. Arrow keys move between memory bytes. **Esc** dismisses help.

- Paste a `pub fn run` with scalar arguments. The frontend supplies `no_std`, export naming and a panic handler. No Cargo dependencies or OS imports. See [compiler setup and limits](crates/frontend/README.md). Rust compilation requires macOS `sandbox-exec`; the lab is for local, single-user development only.
- WAT and hexadecimal Wasm inputs bypass rustc. Provide the function export name and comma-separated arguments. Raw Wasm and WAT have no Rust source locations.
- The highlight is the **next** instruction, or the faulting instruction. A Wasm step groups native words by bytecode origin. A source step follows executable DWARF lines, not every syntactic statement. Compiler-generated words can have no source location, and optimized builds can combine or eliminate lines.
- **Verify** compares a fresh native run to an independent Node.js WebAssembly instance. Node is optional for normal execution. This compares returned scalar bits or recognized trap classes, not all side effects, platform behavior or interrupt correctness. Node's floating-point boundary can change NaN payloads.

**Edit a paused run.** Click a stack slot, global or memory byte (or press Enter on it). Enter an integer or `0x` bits for a slot. In Memory, select a bank and jump to a decimal or hex address. Write hex bytes in address order or choose a little-endian integer or float. Check the preview and select **Apply change**, then step in any pane.

An edit changes existing data only, without running an instruction. **Reset** restores the original instance and re-enables **Verify**: the independent Wasm engine cannot reproduce mid-run changes. Instructions, control frames and registers are not editable.

### Watch an interrupt

1. Compile **Rust · function call** and choose Source **Step into**. The worker now has a saved caller. Open **Memory** to see raw bytes and ASCII alongside the stack summaries.
2. Choose **2 · External**, click **Inject IRQ**, then C1 **Step into**. Injection sets a pending bit. Acceptance switches the C1 pane to the real handler without executing a worker instruction. Source, Wasm and the register strip stay on the suspended worker.
3. Step through `event.read`, controller completion and `irq.return`, or choose C1 **Step out** to return directly to the saved worker PC. Source and Wasm steps run through the handler. The timeline shows the order of events; the two stack cards distinguish live operands from saved return records.

The browser starts a periodic timer on source **0** every **64 worker steps**. Pausing and executing handler code do not advance it. **Apply timer** reschedules from the current tick; `0` disables future deadlines without cancelling pending events. **Reset** restores the timer and limits used at compile time.

**Step back** replays to the preceding machine boundary, including IRQ entry and return. Edits and injections made before that boundary are retained; later changes are discarded. Beyond 100,000 boundaries or 1,024 changes, forward execution still works but history requires a reset.

**Compile configuration** selects CPU extensions, operand/control stack sizes and the initial memory budget. **Development faults & page permissions** can deny access to a page or fail the next worker fetch. These changes disable Verify, as do data edits. Verification always runs afresh without interrupts; it checks portable Wasm behavior, not the handler.

## Headless use

```sh
cargo run -p c1-lab -- run examples/factorial.rs run 6
cargo run -p c1-lab -- disasm examples/branch.wat run 1
cargo run -p c1-lab -- verify examples/steps.rs run 6
```

`examples/branch.wat` is a useful stepping case. With argument `1`, one `br_if` executes a conditional jump, stack move, counted drop and jump, preserving `7`. With `0`, it falls through and returns `12`. The CLI also accepts `.wasm` files.

## Components

| Package | Responsibility |
| --- | --- |
| `c1-isa` | Image types, word validation, disassembly and scalar arithmetic |
| `c1-translate` | Wasm validation, C1 code and operand records, stack peaks and debug origins |
| `c1-cpu` | Native fetch and execution, frames, linear memory and faults |
| `c1-platform` | Deterministic protected service and device models |
| `c1-frontend` | Restricted rustc invocation and line mapping |
| `c1-lab` and `web/` | CLI, local JSON debugger, user interface and independent comparison |

The CPU consumes native words and metadata, never Wasm bytecode. The debugger is a development observer outside the simulated program. Its inspection facilities do not give a guest or scheduler access to protected frames. [Integration contracts](docs/contracts.md) describe the internal interfaces. The decision log is [DRAFT2.md](DRAFT2.md).

## Coverage

The web debugger runs one translated worker, including local `call_indirect`, with a separate native IRQ handler and an idle context. [Native platform tests](crates/platform/src/machine/README.md) exercise all proposed checked requests. [Admission](crates/platform/src/admission/README.md) models trusted offline publication. The [scenario ledger](docs/conformance.md) maps Draft 2 §10 to tests and limitations; the [translator profile](crates/translate/README.md) lists supported Wasm features.

## Checks

```sh
cargo test --workspace --locked
python3 -B checks/conformance.py --run --require-complete
node crates/lab/tests/oracle.mjs
node --test web/client.test.cjs
swift web/browser.test.swift  # macOS WebKit, mocked API
python3 -B checks/verify_isa.py
python3 -B checks/transition_cases.py
python3 -B checks/alias_copy.py
node checks/numeric.mjs
```

Use Node.js 22 for the comparison tests. The original `checks/` scripts are independent probes, not CPU conformance results. Features not yet lowered must be rejected rather than emulated with unrestricted host calls. Test results for individual components do not establish full-system C1 conformance.
