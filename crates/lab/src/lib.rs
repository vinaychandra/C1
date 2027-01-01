//! Follow a program from Rust or WebAssembly to a running C1 processor.
//!
//! The debugger shows three views of **one execution**. Only C1 instructions run.
//! A source step and a Wasm step differ in where the debugger stops the CPU.
//!
//! ## Try a branch
//!
//! This block must return one value. If `take` is zero, `i32.add` combines 5 and 7.
//! Otherwise `br_if` leaves the block early with 7. The processor has to save 7
//! and discard 5 before it can jump to the return instruction.
//!
//! ```
//! use c1_lab::{Debugger, Mode, Program};
//!
//! let wat = r#"(module
//!     (func (export "run") (param $take i32) (result i32)
//!         block (result i32)
//!             i32.const 5
//!             i32.const 7
//!             local.get $take
//!             br_if 0
//!             i32.add
//!         end))"#;
//! let program = Program::load("wat", wat, false, "run", &["1".into()])?;
//! let mut lab = Debugger::new(&program)?;
//! let paused = lab.advance(Mode::Run, &[0x0c])?; // Before the branch.
//! assert_eq!(paused["stop"], "breakpoint");
//! let before = lab.steps;
//! lab.advance(Mode::Wasm, &[])?;
//! assert_eq!(lab.steps - before, 4); // Test, move, drop, jump.
//! assert_eq!(lab.advance(Mode::Run, &[])?["results"][0], "7");
//! # Ok::<(), anyhow::Error>(())
//! ```
//!
//! Change the argument to `"0"`. The first jump goes straight to `i32.add`,
//! so the Wasm step takes one C1 instruction and the function returns 12.
//!
//! ## Follow the code
//!
//! 1. [`Program::load`] turns the input into Wasm bytes. For Rust,
//!    [`c1_frontend::compile`] invokes the compiler and [`c1_frontend::lines`]
//!    maps byte offsets back to the snippet.
//! 2. [`c1_translate::translate_with_features`] builds a [`c1_isa::Image`].
//!    To find the Wasm operation behind a native byte address `pc`, look up
//!    `image.origins[pc / 4]`. Setup code can have no origin.
//! 3. [`Debugger::advance`] asks [`c1_platform::machine::Machine::step`] to
//!    advance one boundary at a time. The selected [`Mode`] decides when to
//!    show the next snapshot. [`c1_cpu::Cpu`] holds the worker's live values.
//!
//! ## Interrupt the worker
//!
//! [`Control::Inject`] makes a source pending. The next eligible C1 step enters
//! the handler **before** the worker fetches its next word. The handler has its
//! own stack and program counter. [`Debugger::state`] keeps the suspended worker
//! at the top level and puts the handler under `machine.irq`.
//!
//! ```
//! use c1_lab::{Control, Debugger, Mode, Program};
//!
//! let wat = r#"(module (func (export "run") (result i32) i32.const 7))"#;
//! let program = Program::load("wat", wat, false, "run", &[])?;
//! let mut lab = Debugger::new(&program)?;
//! let saved_pc = lab.cpu.pc;
//! lab.control(Control::Inject { value: 2 })?;
//! assert_eq!(lab.advance(Mode::Isa, &[])?["stop"], "interrupt");
//! assert_eq!(lab.advance(Mode::IsaOut, &[])?["stop"], "return");
//! assert_eq!((lab.cpu.pc, lab.steps), (saved_pc, 0));
//! # Ok::<(), anyhow::Error>(())
//! ```
//!
//! [`verify()`] compares a fresh run with Node's WebAssembly engine. It can
//! check the result of the branch above. Only a native trace can show whether
//! the interrupt returned to the right instruction.

mod debugger;
pub mod instruction_help;
mod program;
mod verify;
pub use verify::{compare_app, verify, verify_configured};

pub use debugger::{Control, Debugger, Mode, Settings};
pub use program::{Program, SystemProfile, Translation};
