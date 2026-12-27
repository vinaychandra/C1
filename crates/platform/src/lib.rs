//! Run C1 code with interrupts, protected contexts and shared memory.
//!
//! A [`c1_cpu::Cpu`] holds the registers and stacks for one execution context.
//! A [`machine::Machine`] keeps those CPUs alive and selects which one can issue
//! the next instruction. Start at [`machine::Machine::step`] to see how the
//! processor, interrupt controller and scheduler interact.
//!
//! ## What happens when a timer fires?
//!
//! 1. The host advances simulated time with [`devices::Devices::advance_ticks`].
//!    Reaching the timer's deadline makes its interrupt source pending.
//! 2. At the next eligible boundary, [`devices::Devices::claim_if`] offers a
//!    source. [`contexts::Contexts::request_irq`] must be able to suspend the
//!    worker and activate the handler before the controller commits the claim.
//! 3. [`machine::Step::Interrupt`] reports the switch. No instruction ran, so
//!    the worker's program counter still points to the word it was about to fetch.
//! 4. The handler reads the captured event and completes the device request.
//!    `IRQ.RETURN` is a separate operation: it can resume only the suspension
//!    that this interrupt created. A newer suspension of the same worker won't do.
//!
//! ## Who decides what a program may use?
//!
//! - [`admission`] checks the program and provider before a launch. Replacing a
//!   binding changes what a future caller gets, not a return already on the stack.
//! - [`contexts`] checks which domain may create, schedule or retire a context.
//!   It also records which worker and fault a recovery handler has accepted.
//! - [`ownership`] resolves memory bindings to backing pages. Two addresses can
//!   name the same bytes yet carry different permissions. Revoking one grant
//!   need not remove access through another.
//! - [`devices`] checks device assignments and register accesses. An assignment
//!   identifies the owner, the allowed byte range and the permitted operations.
//!
//! The host sets up these services. A guest can only request changes through
//! the simulated instruction set. The model orders events one at a time, even
//! when a test moves a worker between cores.

pub mod admission;
pub mod contexts;
pub mod devices;
pub mod machine;
pub mod ownership;
