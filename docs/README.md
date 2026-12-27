# How C1 Lab runs a program

For the plan from First Boot to hardware, see the [C1 roadmap](roadmap.md).

Start with [Why C1?](https://vinaychandra.dev/C1/why-c1.html) for the idea behind the processor. Then open
[Inside C1](https://vinaychandra.dev/C1/book.html) for a tour of the machine. This guide uses the second
book’s branch example to help you find your way through the Rust code.

A single Wasm operation can take several C1 instructions. You can see why with
[branch.wat](../examples/branch.wat), a function that chooses between returning
`7` and adding `5 + 7`.

```sh
cargo run --locked -p c1-lab -- disasm examples/branch.wat run 1
```

Find `br_if 0` in the listing. The same Wasm offset, `0x2a`, appears four times:

| C1 byte address | Instruction | Effect |
| --- | --- | --- |
| `0x0c` | `jz 0x1c` | Pop the condition. Zero jumps to the addition. |
| `0x10` | `stack.move 2, 1, 1` | Copy the `7` into the slot that held `5`. |
| `0x14` | `drop 1` | Remove the extra copy. Only one result can leave the block. |
| `0x18` | `jmp 0x20` | Skip the addition and return `7`. |

Try `run` instead of `disasm`. Argument `1` takes eight C1 steps. Argument `0`
takes six: it skips the stack cleanup and returns `12`. Both paths execute the
same Wasm branch, but they leave different work for the processor.

## Find the code behind a step

Start with [`Program::load`](../crates/lab/src/program.rs). Rust goes through the
[compiler](../crates/frontend/README.md); WAT and binary Wasm skip that step.
The [translator](../crates/translate/README.md) validates the module and emits an
[`Image`](../crates/isa/src/lib.rs) containing C1 words, constants and function
descriptions. It also records which Wasm operation produced each word.

At run time, [`Machine::step`](../crates/platform/src/machine/README.md) checks
for interrupts before fetching a word. The [CPU](../crates/cpu/README.md) runs
ordinary instructions. The machine handles requests that can change which
context runs or what it may access.

After each step, the [debugger](../crates/lab/src/debugger.rs) works backwards
from the program counter. The word at byte address `pc` has index `pc / 4`.
Its origin identifies the Wasm operation. For Rust, the compiler's line table
connects that operation to a source line. A word can have no source location,
and a Wasm operation can produce no words at all.

## Build and read the Rustdoc

```sh
cargo doc --workspace --locked --no-deps --document-private-items
cargo test --workspace --locked --doc
```

Open `target/doc/c1_lab/index.html`. The examples there let you step the branch
and interrupt a worker using Rust. Follow the links into the other five crates.
Publish the **whole** `target/doc/` tree, including its assets and source pages.
Private documentation exposes implementation details and source code.

Cargo gives the CLI and the lab library the same output name. To include the
CLI and HTTP server, build them separately so they don't overwrite the library:

```sh
cargo doc --locked --no-deps --document-private-items -p c1-lab --bin c1-lab --target-dir target/cli
```

Cargo may warn that the output filenames match. The separate `--target-dir`
keeps the CLI at `target/cli/doc/c1_lab/index.html` and leaves the library intact.
Cargo excludes test harnesses from the library manual. Read the comments beside
the [tests](conformance.md) for the cases they distinguish.

## Where to look next

- [Debugger API](contracts.md): compile, pause, inspect and edit a session.
- [Admission](../crates/platform/src/admission/README.md): which code may start and what happens when a provider changes.
- [Contexts](../crates/platform/src/contexts/README.md): who may resume a worker or handle its fault.
- [Audit](c1-audit.md): failures that a correct return value alone can hide.
- [Conformance](conformance.md): reproduce the checks against Draft 2.
