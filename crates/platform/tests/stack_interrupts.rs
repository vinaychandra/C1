//! Stack placement and protected continuations at IRQ and fault boundaries.
//!
//! Snapshot the worker's visible stack and frame state while a native handler
//! runs. Then finish the call, move or return to expose replay or damage to
//! private control records that a snapshot alone would miss.

use c1_cpu::Config;
use c1_isa::{Function, Image, Signature, Ty};
use c1_platform::{contexts::*, devices::*, machine::*};

const ENABLE_IRQ: [u32; 3] = [constant(1), 0xe0010000, 0x02000001];
const NOP: u32 = 0x01000000;
const RETURN_PLACED: u32 = 0x17000000;
const LOCALS_RESERVE: u32 = 0x3d000000;

/// Encodes a small unsigned immediate for the raw fixture programs.
const fn constant(value: u32) -> u32 {
    0x04000000 | value
}

/// Encodes a move between depths below SP, with a count of 1 to 32 slots.
const fn move_slots(dst: u32, src: u32, count: u32) -> u32 {
    0x2d000000 | dst << 14 | src << 5 | (count - 1)
}

/// Describes an I64-only function, converting its entry word index to a byte PC.
fn function(word_index: u64, params: usize, results: usize, peak: u32) -> Function {
    Function {
        entry: word_index * 4,
        sig: Signature {
            params: vec![Ty::I64; params],
            results: vec![Ty::I64; results],
        },
        peak,
        ..Default::default()
    }
}

/// Packages hand-encoded words and exports the first declared function as `run`.
fn image(words: Vec<u32>, functions: Vec<Function>) -> Image {
    Image {
        words,
        functions,
        exports: [("run".into(), 0)].into(),
        ..Default::default()
    }
}

/// Completes the captured source and balances the handler stack on its next activation.
fn irq_image() -> Image {
    image(
        vec![
            constant(1),
            constant(8),
            0xe0320001,
            0x02000001,
            0xe0330006,
            0x02000001,
            0xe0310002,
            0x02000001,
            0x10fffff8,
        ],
        vec![function(0, 0, 0, 4)],
    )
}

/// One worker with separate contexts for interrupts, faults and retirement.
struct Fixture<'a> {
    machine: Machine<'a>,
    worker: ContextId,
    irq: ContextId,
    recovery: ContextId,
    idle: ContextId,
}

/// Visible worker continuation, excluding the private contents of control records.
#[derive(Debug, PartialEq, Eq)]
struct StackState {
    pc: u64,
    fp: usize,
    depth: usize,
    function: usize,
    slots: Vec<u64>,
}

impl<'a> Fixture<'a> {
    /// Boots the worker with explicit stack limits and readies source 0 for injection.
    fn new(
        worker: &'a Image,
        args: &[u64],
        config: Config,
        irq: &'a Image,
        service: &'a Image,
    ) -> Self {
        let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let domain = contexts
            .provision_domain([
                Permission {
                    power: Power::InterruptEnable,
                    scope: Scope::Core(0),
                },
                Permission {
                    power: Power::Schedule,
                    scope: Scope::AllDomains,
                },
            ])
            .unwrap();
        let mut machine = Machine::new(contexts, Devices::new(1, 0).unwrap());
        let worker = machine
            .provision(
                domain,
                ContextSpec::worker(1, 1, 1, 0),
                worker,
                "run",
                args,
                config,
            )
            .unwrap();
        let mut provision = |n, role, code| {
            machine
                .provision(
                    domain,
                    ContextSpec::worker(n, n, n, 0).with_role(role),
                    code,
                    "run",
                    &[],
                    Config::default(),
                )
                .unwrap()
        };
        let irq = provision(2, Role::Irq(0), irq);
        let recovery = provision(3, Role::Recovery, service);
        let idle = provision(4, Role::Idle(0), service);
        for (route, target) in [
            (Route::Irq(0), irq),
            (Route::Fault(domain), recovery),
            (Route::Idle(0), idle),
        ] {
            machine.contexts.provision_route(route, target).unwrap();
        }
        machine.contexts.bootstrap(0, worker).unwrap();
        let bank = machine
            .devices
            .assign_bank(
                Bank::Controller,
                domain.raw(),
                0..0x20000,
                BankRights::READ_WRITE,
            )
            .unwrap();
        assert_eq!(bank, 1);
        machine
            .devices
            .write(domain.raw(), bank, 0x10008, 4, 1)
            .unwrap();
        Self {
            machine,
            worker,
            irq,
            recovery,
            idle,
        }
    }

    /// Snapshots visible slots and frame registers even when the worker is suspended.
    fn state(&self) -> StackState {
        let cpu = self.machine.cpu(self.worker).unwrap();
        StackState {
            pc: cpu.pc,
            fp: cpu.fp,
            depth: cpu.depth,
            function: cpu.function,
            slots: cpu.stack.clone(),
        }
    }

    /// Requires a worker instruction at this word index, not a fault or transfer.
    fn retire(&mut self, word_index: u64) {
        assert!(
            matches!(self.machine.step().unwrap(), Step::Instruction { context, pc }
            if context == self.worker && pc == 4 * word_index),
            "worker should retire word {word_index}"
        );
    }

    /// Runs an IRQ through completion and return, checking the worker snapshot at every step.
    fn interrupt(&mut self) {
        let before = self.state();
        self.machine.devices.pend(0);
        assert!(
            matches!(self.machine.step().unwrap(), Step::Interrupt { from, to, source: 0 }
            if (from, to) == (self.worker, self.irq))
        );
        assert_eq!(
            self.machine.contexts.state(self.worker),
            Some(State::Suspended)
        );
        assert!(self.machine.devices.ia());
        assert_eq!(self.state(), before);
        let handler_pc = self.machine.cpu(self.irq).unwrap().pc;
        let prefix: &[u64] = match handler_pc {
            0 => &[0, 4, 8, 12, 16, 20],
            28 => &[28, 32, 0, 4, 8, 12, 16, 20],
            other => panic!("unexpected IRQ continuation {other}"),
        };
        for &expected in prefix {
            assert!(
                matches!(self.machine.step().unwrap(), Step::Instruction { context, pc }
                if context == self.irq && pc == expected)
            );
            assert_eq!(self.state(), before);
        }
        assert!(self.machine.cpu(self.irq).unwrap().stack.is_empty());
        assert!(
            matches!(self.machine.step().unwrap(), Step::Transition(Transition::Transferred { from, to })
            if (from, to) == (self.irq, self.worker))
        );
        assert!(!self.machine.devices.ia());
        assert!(self.machine.devices.ie());
        assert_eq!(self.state(), before);
    }

    /// Checks `(pc, cause, info0, info1)` and verifies recovery starts without worker progress.
    fn fault(&mut self, diagnostic: (u64, u16, u64, u64)) {
        let before = self.state();
        let Step::Fault {
            context,
            fault,
            transition,
        } = self.machine.step().unwrap()
        else {
            panic!("expected fault at worker PC {}", before.pc);
        };
        assert_eq!(context, self.worker);
        assert_eq!(
            (fault.pc, fault.cause, fault.info0, fault.info1),
            diagnostic
        );
        assert_eq!(
            transition,
            Transition::Transferred {
                from: self.worker,
                to: self.recovery
            }
        );
        assert_eq!(
            self.machine.contexts.state(self.worker),
            Some(State::Suspended)
        );
        assert_eq!(self.state(), before);
        assert!(self.machine.cpu(self.worker).unwrap().result.is_none());
    }

    /// Checks that root return publishes the expected values and starts the idle context.
    fn exit(&mut self, results: &[u64]) {
        assert!(
            matches!(self.machine.step().unwrap(), Step::Transition(Transition::Transferred { from, to })
            if (from, to) == (self.worker, self.idle))
        );
        assert_eq!(
            self.machine.contexts.state(self.worker),
            Some(State::Terminated)
        );
        assert_eq!(
            self.machine.cpu(self.worker).unwrap().result.as_deref(),
            Some(results)
        );
        assert!(
            matches!(self.machine.step().unwrap(), Step::Instruction { context, pc: 0 }
            if context == self.idle)
        );
    }
}

/// Operand and control deficits are independent byte counts; exact-fit calls still unwind in order.
#[test]
fn s1_outer_and_nested_calls_report_deficits_before_consuming_the_pair() {
    let worker = image(
        [
            ENABLE_IRQ.as_slice(),
            &[
                constant(90),
                constant(91),
                0x23000000,
                0x1a000000,
                RETURN_PLACED | 4,
                0x23000001,
                0x1a000000,
                RETURN_PLACED | 3,
                constant(81),
                constant(82),
                RETURN_PLACED | 2,
            ],
        ]
        .concat(),
        vec![
            function(0, 0, 4, 4),
            function(8, 1, 3, 3),
            function(11, 0, 2, 4),
        ],
    );
    let irq = irq_image();
    let service = image(vec![NOP], vec![function(0, 0, 0, 0)]);
    // Outer B=1, P=1; nested B=2, P=0. Both require 4 slots above B.
    for (slots, control, fault) in [
        (4, 48, Some((24, 0x30, 8, 0))),
        (6, 16, Some((24, 0x30, 0, 8))),
        (4, 16, Some((24, 0x30, 8, 8))),
        (5, 24, Some((36, 0x30, 8, 24))), // outer activation fits both bounds exactly
        (5, 48, Some((36, 0x30, 8, 0))),
        (6, 40, Some((36, 0x30, 0, 8))),
        (5, 40, Some((36, 0x30, 8, 8))),
        (6, 48, None),
    ] {
        let mut f = Fixture::new(
            &worker,
            &[],
            Config {
                operand_bytes: slots * 8,
                control_bytes: control,
                bindings: vec![1, 2],
                ..Default::default()
            },
            &irq,
            &service,
        );
        for index in 0..6 {
            f.retire(index);
        }
        assert_eq!(
            f.state(),
            StackState {
                pc: 24,
                fp: 0,
                depth: 0,
                function: 0,
                slots: vec![90, 91, 1, 1]
            }
        );
        f.interrupt();
        if let Some(diagnostic @ (24, ..)) = fault {
            f.fault(diagnostic);
            continue;
        }
        f.retire(6);
        f.retire(8);
        assert_eq!(
            f.state(),
            StackState {
                pc: 36,
                fp: 1,
                depth: 1,
                function: 1,
                slots: vec![90, 91, 2, 1]
            }
        );
        f.interrupt();
        if let Some(diagnostic) = fault {
            f.fault(diagnostic);
            continue;
        }
        f.retire(9);
        assert_eq!(
            f.state(),
            StackState {
                pc: 44,
                fp: 2,
                depth: 2,
                function: 2,
                slots: vec![90, 91]
            }
        );
        for index in [11, 12, 13] {
            f.retire(index);
        }
        assert_eq!(
            f.state(),
            StackState {
                pc: 40,
                fp: 1,
                depth: 1,
                function: 1,
                slots: vec![90, 91, 81, 82]
            }
        );
        f.retire(10);
        assert_eq!(
            f.state(),
            StackState {
                pc: 28,
                fp: 0,
                depth: 0,
                function: 0,
                slots: vec![90, 91, 81, 82]
            }
        );
        f.exit(&[90, 91, 81, 82]);
    }
}

/// Original arguments reveal replay of an overlapping move after IRQ return.
#[test]
fn s2_irq_resumes_after_each_overlapping_move_and_reserve_word() {
    let worker = image(
        [
            ENABLE_IRQ.as_slice(),
            &[
                move_slots(80, 70, 32),
                move_slots(48, 38, 32),
                move_slots(16, 6, 6),
                0x0200000a,
                LOCALS_RESERVE | 2,
                LOCALS_RESERVE | 1,
                constant(701),
                0x21000046,
                constant(702),
                0x21000047,
                constant(703),
                0x21000048,
                RETURN_PLACED | 73,
            ],
        ]
        .concat(),
        vec![function(0, 80, 73, 1)],
    );
    let irq = irq_image();
    let service = image(vec![NOP], vec![function(0, 0, 0, 0)]);
    let arguments: Vec<_> = (900..910).chain(100..170).collect();
    let mut f = Fixture::new(
        &worker,
        &arguments,
        Config {
            operand_bytes: 81 * 8,
            control_bytes: 0,
            ..Default::default()
        },
        &irq,
        &service,
    );
    for index in 0..3 {
        f.retire(index);
    }
    // Source values come from the immutable original arguments, never from the
    // post-move stack. Replaying either overlapping move would change them.
    let mut expected = arguments.clone();
    for (word, placed) in [(3, 0..32), (4, 32..64), (5, 64..70)] {
        f.retire(word);
        expected[placed.clone()].copy_from_slice(&arguments[placed.start + 10..placed.end + 10]);
        assert_eq!(
            f.state(),
            StackState {
                pc: (word + 1) * 4,
                fp: 0,
                depth: 0,
                function: 0,
                slots: expected.clone()
            }
        );
        f.interrupt();
    }
    f.retire(6);
    for (word, len) in [(7, 72), (8, 73)] {
        f.retire(word);
        let state = f.state();
        assert_eq!(
            (state.pc, state.fp, state.depth, state.slots.len()),
            ((word + 1) * 4, 0, 0, len)
        );
        // Reserved slots are not observable guest values before the writes.
        assert_eq!(state.slots[..70], arguments[10..]);
        f.interrupt();
    }
    for index in 9..15 {
        f.retire(index);
    }
    expected.truncate(70);
    expected.extend([701, 702, 703]);
    assert_eq!(f.state().slots, expected);
    f.exit(&expected);
}

/// A fresh table read sees the replacement, but the tail still enters the checked callee.
#[test]
fn s3_tail_keeps_checked_pair_after_native_table_mutation_and_each_move() {
    // Select a pair from a table entry, then change the entry from ref.func 1
    // to ref.func 2 after checking. The alternate has the same signature but
    // different code and a peak that would not fit the allocated operand stack.
    let mut worker = image(
        [
            ENABLE_IRQ.as_slice(),
            &[
                constant(0),
                0x28000000,
                constant(2),
                0x08510000,
                0x11000003,
                0x23000000,
                0x10000002,
                0x23000001,
                0x59000000,
                constant(0),
                constant(3),
                0x29000000,
                constant(0),
                0x28000000,
                0x02000001,
                move_slots(82, 72, 32),
                move_slots(50, 40, 32),
                move_slots(18, 8, 6),
                0x5c000000,
                RETURN_PLACED | 70,
                constant(777),
                0x21000000,
                RETURN_PLACED | 70,
            ],
        ]
        .concat(),
        vec![
            function(0, 80, 70, 4),
            function(22, 70, 70, 0),
            function(23, 70, 70, 20),
        ],
    );
    worker.tables.push(c1_isa::Table {
        min: 1,
        elements: vec![(0, vec![2])],
        ..Default::default()
    });
    let irq = irq_image();
    let service = image(vec![NOP], vec![function(0, 0, 0, 0)]);
    let arguments: Vec<_> = (900..910).chain(100..170).collect();
    let mut f = Fixture::new(
        &worker,
        &arguments,
        Config {
            operand_bytes: 84 * 8,
            control_bytes: 0,
            bindings: vec![1, 2],
            ..Default::default()
        },
        &irq,
        &service,
    );
    for index in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] {
        f.retire(index);
    }
    let mut expected = arguments.clone();
    expected.extend([1, 1]);
    assert_eq!(f.state().slots, expected);
    f.retire(11); // TAIL_CHECK STACK
    assert_eq!(
        f.state(),
        StackState {
            pc: 48,
            fp: 0,
            depth: 0,
            function: 0,
            slots: expected.clone()
        }
    );
    f.interrupt();
    for index in 12..17 {
        f.retire(index);
    }
    assert_eq!(f.state().slots.last(), Some(&3)); // a fresh TABLE.GET sees the alternate
    f.retire(17);
    for (word, placed) in [(18, 0..32), (19, 32..64), (20, 64..70)] {
        f.retire(word);
        expected[placed.clone()].copy_from_slice(&arguments[placed.start + 10..placed.end + 10]);
        assert_eq!(
            f.state(),
            StackState {
                pc: (word + 1) * 4,
                fp: 0,
                depth: 0,
                function: 0,
                slots: expected.clone()
            }
        );
        f.interrupt();
    }
    f.retire(21);
    assert_eq!(
        f.state(),
        StackState {
            pc: 88,
            fp: 0,
            depth: 0,
            function: 1,
            slots: arguments[10..].to_vec()
        }
    );
    f.interrupt();
    f.exit(&arguments[10..]);
}

/// Repair retries the final tail word without replaying placement or losing the caller's return.
#[test]
fn s3_final_tail_record_fault_retries_only_repaired_reads() {
    let irq = irq_image();
    let recovery = image(
        vec![
            0xe0320004,
            0x02000001, // capture Worker before resolving the event
            0xe0320003,
            0x02000001,
            constant(1),
            0xe0300051, // resolve Retry
            0x02000001,
            0xe0030000, // discard status and switch to Worker
        ],
        vec![function(0, 0, 0, 4)],
    );
    let arguments = [900, 901, 11, 12, 13, 14];
    for (has_record, fetch) in [(false, false), (true, true), (true, false)] {
        let mut worker = image(
            [
                ENABLE_IRQ.as_slice(),
                &[
                    0x18000001,
                    RETURN_PLACED | 4,
                    0x57000002,
                    move_slots(6, 4, 4),
                    0x5b000005,
                    RETURN_PLACED | 4,
                ],
            ]
            .concat(),
            vec![
                function(0, 6, 4, 1),
                function(5, 6, 4, 0),
                function(8, 4, 4, 0),
            ],
        );
        // Final instruction at PC 28: align down to 24, then add 5*8.
        if has_record {
            worker.records.insert(64, 2);
        }
        let mut f = Fixture::new(
            &worker,
            &arguments,
            Config {
                operand_bytes: 7 * 8,
                control_bytes: 24,
                ..Default::default()
            },
            &irq,
            &recovery,
        );
        for index in [0, 1, 2, 3, 5, 6] {
            f.retire(index);
        }
        let after_move = StackState {
            pc: 28,
            fp: 0,
            depth: 1,
            function: 1,
            slots: vec![11, 12, 13, 14, 13, 14],
        };
        assert_eq!(f.state(), after_move);
        f.interrupt();
        if fetch {
            f.machine.inject_fetch_failure(f.worker, 28).unwrap();
            f.fault((28, 0x60, 0, 0x30155));
        } else if has_record {
            f.machine.inject_next_record_failure(f.worker).unwrap();
            f.fault((28, 0x60, 0, 0x31259));
        } else {
            f.fault((28, 0x60, 0, 0x11259));
        }
        let occurrence = f.machine.contexts.event_read(0, EventField::Occurrence);
        assert_eq!(occurrence.status, Status::Success);
        assert_eq!(
            f.machine.contexts.event_read(0, EventField::Worker),
            EventRead::success(f.worker.raw())
        );
        assert_eq!(
            f.machine.confirm_fetch_repair(occurrence.value).is_ok(),
            fetch
        );
        assert!(
            f.machine
                .confirm_record_repair(occurrence.value + 1)
                .is_err()
        );
        assert_eq!(
            f.machine.confirm_record_repair(occurrence.value).is_ok(),
            has_record && !fetch
        );
        for index in 0..6 {
            assert!(
                matches!(f.machine.step().unwrap(), Step::Instruction { context, pc }
                if context == f.recovery && pc == 4 * index)
            );
        }
        let status = if has_record {
            Status::Success
        } else {
            Status::Unavailable
        };
        assert_eq!(
            f.machine.cpu(f.recovery).unwrap().stack,
            [f.worker.raw(), status as u64]
        );
        assert_eq!(f.state(), after_move);
        if !has_record {
            continue;
        }
        assert!(
            matches!(f.machine.step().unwrap(), Step::Instruction { context, pc: 24 } if context == f.recovery)
        );
        assert!(
            matches!(f.machine.step().unwrap(), Step::Transition(Transition::Transferred { from, to })
            if (from, to) == (f.recovery, f.worker))
        );
        assert_eq!(f.state(), after_move);
        f.retire(7);
        assert_eq!(
            f.state(),
            StackState {
                pc: 32,
                fp: 0,
                depth: 1,
                function: 2,
                slots: arguments[2..].to_vec()
            }
        );
        f.retire(8);
        assert_eq!(
            f.state(),
            StackState {
                pc: 16,
                fp: 0,
                depth: 0,
                function: 0,
                slots: arguments[2..].to_vec()
            }
        );
        f.exit(&arguments[2..]);
    }
}

/// The caller's value below FP cannot satisfy a missing callee result.
#[test]
fn s4_malformed_nested_return_does_not_become_root_exit() {
    let worker = image(
        vec![
            constant(42),
            0x18000001,
            RETURN_PLACED | 1,
            RETURN_PLACED | 1,
        ],
        vec![function(0, 0, 1, 1), function(3, 0, 1, 1)],
    );
    let irq = irq_image();
    let service = image(vec![NOP], vec![function(0, 0, 0, 0)]);
    let mut f = Fixture::new(&worker, &[], Config::default(), &irq, &service);
    f.retire(0);
    f.retire(1);
    assert_eq!(
        f.state(),
        StackState {
            pc: 12,
            fp: 1,
            depth: 1,
            function: 1,
            slots: vec![42]
        }
    );
    // Missing result, not a missing control record: the caller's 42 is
    // below FP and must not be mistaken for the callee's return value.
    f.fault((12, 0x31, 0, 0));

    let root = image(
        vec![constant(42), RETURN_PLACED | 1],
        vec![function(0, 0, 1, 1)],
    );
    let mut f = Fixture::new(
        &root,
        &[],
        Config {
            control_bytes: 0,
            ..Default::default()
        },
        &irq,
        &service,
    );
    f.retire(0);
    assert_eq!(f.state().depth, 0);
    f.exit(&[42]);
}

/// Two bindings to one callee are not interchangeable after the stack check.
#[test]
fn s3_placed_tail_rejects_a_substituted_pair_even_if_it_names_the_same_function() {
    let worker = image(
        [
            ENABLE_IRQ.as_slice(),
            &[
                0x23000000, // pair for binding 0
                0x59000000, // check pair
                move_slots(4, 3, 1),
                0x02000002, // replace pair with binding 1
                0x23000001,
                0x5c000000,
                RETURN_PLACED | 1,
            ],
        ]
        .concat(),
        vec![function(0, 2, 1, 2), function(9, 1, 1, 0)],
    );
    let irq = irq_image();
    let service = image(vec![NOP], vec![function(0, 0, 0, 0)]);
    let mut f = Fixture::new(
        &worker,
        &[900, 42],
        Config {
            operand_bytes: 32,
            control_bytes: 0,
            bindings: vec![1, 1],
            ..Default::default()
        },
        &irq,
        &service,
    );
    for index in 0..6 {
        f.retire(index);
    }
    assert_eq!(f.state().slots, [42, 42, 1, 1]);
    f.interrupt();
    f.retire(6);
    f.retire(7);
    assert_eq!(f.state().slots, [42, 42, 2, 1]);
    f.interrupt();
    f.fault((32, 0, 0x5c000000, 0));
}
