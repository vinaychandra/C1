# Write your own apps

[Start the Lab](../../README.md) on macOS, then open [Write your own apps](http://127.0.0.1:7321/boot#apps). The first board is already built and paused. Choose **Run to IRQ** to catch the timer interrupting an app. Choose **Run to idle** to see all three results.

| App | What it does | Try another argument |
| --- | --- | --- |
| A · [Parser](parser.rs) | Reads `12,7,31,10` and divides the sum by 3. | `4` changes `20` to `15`. |
| B · [Compressor](compress.rs) | Encodes repeated bytes as pairs: `AAAA` becomes `(4, A)`. | `7` processes just `AAAABBB`, producing 4 bytes instead of 10. |
| C · [Database](database.rs) | Inserts, updates and deletes rows, then looks up key 7. | Key `9` was deleted, so it returns `0` instead of `25`. |

## Make a change

Pick an app tab. Edit the source or its comma-separated arguments, then choose **Build & run**. A failed build leaves the last successful board intact. **Reset** replays that build, not your drafts. Drafts live in this page; copy anything you want to keep before reloading.

To start from scratch, replace the editor contents with `pub fn run(x: u32) -> u32 { x.wrapping_add(1) }` and set the argument to `41`. You can mix Rust snippets and WAT modules on one board. Each exports `run`, takes zero to four `i32` arguments and returns one `i32`. The Lab displays raw unsigned results. Use at most 16 KiB of source, no start function, no imports and at most one private 32-bit memory of up to two initial pages. The [guest scheduler](../../os/first-boot/apps.rs) retires unfinished apps after 104 rounds.

## Check a failure

Select **Store then trap** and **Replace draft**. Build and run. The [example](trap.wat) writes `2A` at `0xffff` before dividing by zero. Its peers still finish. Set its argument to `2` to return `42` instead.

**Compare compiled apps** runs each last-built module afresh in Node’s WebAssembly engine and on base and extended C1. It checks the return or trap and every byte of final memory, not just the debugger sample. If memory exists, export it exactly once. Growth operations, missing Node or exhausted budgets give **Unavailable**, not a pass. This check does not replay interrupts or validate scheduling.

## Let two apps talk

Choose **Try shared pair**, then **Build & run**. [A](request.wat) writes `6` and `7`. [B](respond.wat) multiplies them and writes the answer. A reads `42`; B returns `1` for one request served. Change `i32.mul` to `i32.add` in **App B** and rebuild. A now returns `13` without any edit to A.

Each app has a private first page. Both can read and write the **entire second page**. Its first four 32-bit words hold the operands, answer and flag (`1` ready, `2` answered). The board sets up the [memory binding](../../crates/translate/README.md) before launch. The scheduler gets no copy. This pair needs its peer, so comparison against a standalone Wasm run is disabled. **Back to private drafts** restores the other editors; rebuild to switch the live board.
