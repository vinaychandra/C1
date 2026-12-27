# C1 Lab

Compile a Rust snippet, inspect the resulting WebAssembly and step a software CPU through the actual 32-bit words of [Draft 2 candidate C1](DRAFT2-ISA.md). This is an instruction-level development model, not a timing model, a production security boundary or a frozen ABI.

## Try it

From the repository root with Rust 1.88+ and rustup:

```sh
rustup target add wasm32-unknown-unknown
cargo run --locked -p c1-lab -- serve
```

Open **http://127.0.0.1:7321/**. Choose **Compile**, then **Source**, **Wasm** or **C1**. Try the default sum with `8`: **Run** should return `36`. Click a gutter to break before a native instruction. **Reset** starts a new instance. The local server holds one active program; compiling in another tab replaces it.

- Paste a `pub fn run` with scalar arguments. The frontend supplies `no_std`, export naming and a panic handler. No Cargo dependencies or OS imports. See [compiler setup and limits](crates/frontend/README.md). Rust compilation requires macOS `sandbox-exec`; the lab is for local, single-user development only.
- WAT and hexadecimal Wasm inputs bypass rustc. Provide the function export name and comma-separated arguments. Raw Wasm and WAT have no Rust source locations.
- The highlight is the **next** instruction, or the faulting instruction. A Wasm step groups native words by bytecode origin. A source step follows executable DWARF lines, not every syntactic statement. Compiler-generated words can have no source location, and optimized builds can combine or eliminate lines.
- **Verify** compares a fresh native run to an independent Node.js WebAssembly instance. Node is optional for normal execution. This compares returned scalar bits or recognized trap classes, not all side effects, platform behavior or interrupt correctness. Node's floating-point boundary can change NaN payloads.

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

The web debugger runs one instance. [Native platform tests](crates/platform/src/machine/README.md) exercise interrupts, scheduling and recovery using the same CPU. The [translator profile](crates/translate/README.md) and [C1 audit](docs/c1-audit.md) list remaining gaps, including imports, indirect calls, shared ownership integration and protected image admission. A translated image is not proof of production sealing.

## Checks

```sh
cargo test --workspace --locked
node crates/lab/tests/oracle.mjs
node --test web/client.test.cjs
python3 -B checks/verify_isa.py
python3 -B checks/transition_cases.py
python3 -B checks/alias_copy.py
node checks/numeric.mjs
```

Use Node.js 22 for the comparison tests. The original `checks/` scripts are independent probes, not CPU conformance results. Features not yet lowered must be rejected rather than emulated with unrestricted host calls. Test results for individual components do not establish full-system C1 conformance.
