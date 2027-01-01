# C1 Lab

Step through a Rust function and watch what happens to its values on a C1 processor.
The middle pane shows the WebAssembly (Wasm) that Rust produced. The right pane shows
the instructions the simulator actually runs.

C1 is the current [Draft 2 instruction set](DRAFT2-ISA.md). The lab models instruction
behavior, not hardware timing.

The [C1 roadmap](docs/roadmap.md) describes the path from a small operating
system to independent verification and hardware.

**[New to C1?](https://vinaychandra.dev/C1/)** Start with
[Why C1?](https://vinaychandra.dev/C1/why-c1.html). Mira wants to keep her
survey private from the kernel and inspect a map app on her own laptop. Who
gets to decide? Then read [Inside C1](https://vinaychandra.dev/C1/book.html) to follow
a branch and a timer interrupt through the processor. You can also open
`docs/index.html` offline to read both books.

## Run the lab

Use Rust 1.88 or later. On macOS, install the Wasm target for Rust snippets:

```sh
rustup target add wasm32-unknown-unknown
cargo run --locked -p c1-lab -- serve
```

Open [127.0.0.1:7321](http://127.0.0.1:7321/), choose **Compile**, then **Run**.
The default example sums the integers from 1 through 8. You should see `36`.

Rust snippets need the [macOS compiler sandbox](crates/frontend/README.md).
On other systems, start the server with the same Cargo command and select a
**WAT** example. WAT is the text form of WebAssembly. You can also paste Wasm
bytes as hex. Only Rust has source line information.

To try your own Rust code, paste a top-level `pub fn run` and enter its arguments
in order, separated by commas. The lab supplies `no_std` and a panic handler.

Keep the server local. It holds one editor session and one First Boot board.
Compiling in another editor tab replaces the program, not the board. After changing
the UI or simulator, stop the server, rerun the Cargo command and reload the tab.

## Boot two applications

On macOS with the Rust target above, open the [First Boot debugger](http://127.0.0.1:7321/boot)
from the lab. Choose **Run to IRQ**, then select **App A** to inspect its saved
stack. The interrupt handler still has the CPU. Select **App A** again to follow
the CPU, then use **Next event** to watch the handoff to B.

For the same event trace in a terminal, run:

```sh
cargo run --locked -p c1-lab -- first-boot
```

Watch the timer interrupt A, the scheduler select B, and A resume at its saved
address. The [scheduler](os/first-boot/scheduler.rs) and [IRQ handler](os/first-boot/interrupt.rs)
run as C1 programs. See [First Boot](os/first-boot/README.md) for the trust boundary.

## Launch a new program after boot

Open [Phase 1 · Lifecycle](http://127.0.0.1:7321/boot#lifecycle) and choose
**Run to loader**. B has trapped and A is still alive. Edit the suggested Rust
program, choose **Admit program**, then **Next event**. The scheduler creates C
in a fresh domain. Compare the bytes B left behind with what C can see.

Run `cargo run --locked -p c1-lab -- first-boot --lifecycle` for the same
[experiment](os/first-boot/README.md#replace-a-failed-application) in a terminal.

## Call a service in another domain

Open [Phase 2 · Service call](http://127.0.0.1:7321/boot#ipc) and press **Next message**.
Watch B post a product, then A accept it. Choose **Stale reply tag** and
**Start new board** to see why waking up isn’t enough. The [walkthrough](os/ipc/README.md)
also covers cancellation and service failure.

For the same exchange in a terminal, run
`cargo run --locked -p c1-lab -- first-boot --ipc stale 6 7`.

## Test app privacy

Open [Phase 3 · App privacy](http://127.0.0.1:7321/privacy). The scheduler and
the paused app both have a local numbered zero. Which one does the scheduler
read? Choose **Next** to follow the saved return and compare a crash with a
normal exit. The Lab can check private state that the scheduler never receives.

Enter a made-up number and choose **Authorize inspectable copy**. The copy
reads that number from its own memory. Choose **Next** to see the original
resume, then **Keep private** to repeat without a diagnostic. Each choice runs
fresh simulations; the controls replay their results without touching First Boot.

For the same checks as JSON, run `cargo run --locked -p c1-lab -- privacy inspect 37`.
See [who controls inspection](crates/platform/src/admission/README.md#who-controls-inspection)
for the trust assumptions.

## Write your own apps

Open [Phase 4 · Write your own apps](http://127.0.0.1:7321/boot#apps) on macOS.
Choose **Run to idle**. A parses numbers, B compresses text and C looks up a
key. Change A’s argument to `4` and choose **Build & run**. Only A’s result
changes, from `20` to `15`.

Edit or replace any app with Rust or WAT. **Compare compiled apps** checks each
private program against Node and both C1 profiles. To let two programs talk,
choose **Try shared pair** and rebuild. [Try these edits](examples/apps/README.md).

## Follow a call

Select **Rust · function call** and compile without optimization. Use **Step into**
in the Source pane to enter `double`. Notice the new return address under
**Worker · stack & calls**. **Step out** takes you back to the caller. Reset and
try **Step over** to see where the same call ends without visiting its body.

Each pane controls the same machine. Pick the detail you want:

| Pane | Where Step into stops |
| --- | --- |
| Source | A change of source line or function, or a jump back through a loop. |
| Wasm | A new Wasm operation or a backward jump. A single operation can span several C1 words. |
| C1 | One machine step. A long memory copy can make progress without changing the program counter. |

The highlight marks the next instruction, or the instruction that faulted.
A loop can stop on the same line twice. Optimization can also merge or remove lines.
Click the gutter to stop **before** a word runs. Hover or focus an instruction
to see what it does to the stack. Press Esc to close the explanation.

## Change a value

Compile **Rust · wrapping sum** again. Before the first step, click the argument
`8` in **Stack**, enter `3`, and select **Apply change**. Run now returns `6`.
**Reset** restores the compiled argument, so the next run returns `36`.

You can also edit globals and raw memory. In **Memory**, select a bank and enter
a decimal or hex address. Writing `1234` as a 32-bit integer puts `D2 04 00 00`
in consecutive bytes. The preview shows the exact write before you apply it.
Instructions, registers and saved return records stay read-only.

## Interrupt a running program

Choose **WAT · interrupt a child**, click **Compile**, then **Run to IRQ**.
The timer fires after four steps: two in the parent and two in the child.
The child has pushed `6` and `7` but hasn’t multiplied them yet.

Use C1 **Step into** to follow the handler on its own stack. C1 **Step out**
restores the child at `i32.mul`, with both operands intact. **Run** finishes
the multiplication (`42`) and resumes the parent. The parent gets the domain
ID and creation status, not `42`.

To choose the moment yourself, try **Rust · function call**:

1. Pause inside `double`. Select **2 · External** and click **Inject IRQ**.
   The interrupt is pending. The worker hasn't moved.
2. Choose C1 **Step into**. The C1 pane switches to the interrupt handler.
   Compare its private stack with the suspended worker's stack.
3. Step through the handler or use C1 **Step out**. The worker resumes at its
   saved program counter. **Step back** lets you examine the return again.

Source 0 is a timer. By default it fires every 64 worker steps. Time stands still
while you inspect the machine or step through the handler. Set the period to `0`
and choose **Apply timer** to disable future deadlines. This leaves pending
interrupts alone. **Reset** restores the period you chose at compile time.

Use **Compile configuration** to change CPU extensions, stack sizes or the memory
budget. To see a fault, deny access to a page or fail the next worker fetch under
**Development faults & page permissions**.

## Try a system instruction

Choose **WAT · domain create denied**, compile and run. The program can ask for a
child, but it lacks the power to create one. The result is `0, 1`: no domain,
status `UNAVAILABLE`. Change **C1 system imports** to **Domain create** and
compile again. Step through `domain.create`. This time a child appears, suspended,
and the status is `0`. Select **Off** and compile once more. The translator now
rejects the import before the worker can start.

On macOS, **Rust · create a domain** makes the same request and returns just
the domain ID, or zero on refusal. `$launch` names the lab's one-use plan.
The simulated child has no management powers and never runs in this exercise.

## Run a child domain

Choose **WAT · private memory** and click **Compile**. The editor contains
both programs. `run` is the parent, and `child` starts in a fresh instance.

1. Open **Memory** and use C1 **Step into**. The parent writes `7` at address
   zero. `domain.create` creates the child but leaves it suspended.
2. Step again. The lab schedules the child. Address zero now holds `0`.
   The child writes `42` (`2A` in hex) and reads it back.
3. Run to the end. The debugger shows the child's `42` separately. The parent
   still reads `7` from its own memory. Change `42` to `99` and try again.

**Rust · create and run** shows the same handoff with a function call in the
child. **WAT · one launch, two attempts** runs a loop in the child, then tries
the same launch again. The parent gets `0` (success), then `1` (refused).

The **Create & run** preset supplies the scheduler. Creating a domain doesn't
grant access to its memory or turn its return value into a message to the parent.

## More system examples

The **Example** menu also sets up the resources each lesson needs:

| Try | Watch for |
| --- | --- |
| WAT · reuse a launch | The first call creates a child. The same handle fails on the second call. |
| Rust · give up creation | The worker drops its right before using a still-valid launch. Creation returns zero. |
| WAT · grant then drop | The worker gives its peer a right, then gives up its own. Watch the two permissions change. |
| WAT · retire and release | The first release fails. Retire the domain, release the context, then try the stale handle. |

Open **Browse C1 system imports** to see every checked request. **Load WAT probe**
puts a small call in the editor with every argument set to zero and no management rights.
Run it to see how C1 refuses the request. A signature tells you how to ask,
not whether the machine will agree. [Preset details](docs/contracts.md#a-system-request)

The [translation guide](crates/translate/README.md#choose-a-translation-path)
also shows how to link an ordinary Wasm function or try relaxed vector operations
from the command line.

## Check a result

**Verify** compares a fresh C1 run with Node's WebAssembly engine. It checks
returned values or recognized traps, not interrupts or every memory write.
Reset after editing data or injecting a fault to compare the original program.
Node is optional for stepping.

The command line uses the same translator and simulator:

```sh
cargo run --locked -p c1-lab -- disasm examples/branch.wat run 1
cargo run --locked -p c1-lab -- run examples/factorial.rs run 6
cargo run --locked -p c1-lab -- verify examples/steps.rs run 6
```

## Read the implementation

```sh
cargo doc --workspace --locked --no-deps --document-private-items
```

Start at `target/doc/c1_lab/index.html`. The first example follows one Wasm
branch through four C1 instructions. The second interrupts a worker before
its first instruction. Keep the whole `target/doc/` directory together when
publishing so links between crates work.

- [How the parts fit together and how to build the docs](docs/README.md)
- [Debugger HTTP API](docs/contracts.md)
- [Supported Wasm instructions and limits](crates/translate/README.md)
- [What the tests cover](docs/conformance.md) and [what the audit found](docs/c1-audit.md)
- [Architecture decisions](DRAFT2.md) and [the C1 specification](DRAFT2-ISA.md)
