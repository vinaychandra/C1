//! Recovery from native stack exhaustion. A valid backing plan extends the
//! stacks, but only resolving an accepted overflow makes the failed call retryable.

use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*};

#[path = "support/irq.rs"]
mod irq;

/// Builds a native `run` entry with a specified peak in additional operand slots.
fn image(words: &[u32], peak: u32) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    image.functions.push(Function {
        peak,
        ..Default::default()
    });
    image.exports.insert("run".into(), 0);
    image
}

/// Installs the handler as the worker domain's fault recovery destination.
fn fixture<'a>(
    worker: &'a Image,
    handler: &'a Image,
    limits: (usize, usize),
    invalid_handle: bool,
) -> (Machine<'a>, ContextId, ContextId) {
    fixture_role(worker, handler, limits, invalid_handle, Role::Recovery)
}

/// Boots with 16 operand bytes and 24 control bytes, passing the handler a real or corrupted extension handle.
fn fixture_role<'a>(
    worker: &'a Image,
    handler: &'a Image,
    limits: (usize, usize),
    invalid_handle: bool,
    role: Role,
) -> (Machine<'a>, ContextId, ContextId) {
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let domain = contexts
        .provision_domain([Permission {
            power: Power::Schedule,
            scope: Scope::AllDomains,
        }])
        .unwrap();
    let mut machine = Machine::new(contexts, Devices::new(1, 0).unwrap());
    let w = machine
        .provision(
            domain,
            ContextSpec::worker(1, 1, 1, 0),
            worker,
            "run",
            &[],
            Config {
                operand_bytes: 16,
                control_bytes: 24,
                ..Default::default()
            },
        )
        .unwrap();
    let plan = machine
        .provision_stack_extension(w, limits.0, limits.1)
        .unwrap();
    let h = machine
        .provision(
            domain,
            ContextSpec::worker(2, 2, 2, 0).with_role(role),
            handler,
            "run",
            &[
                if invalid_handle {
                    plan ^ (1 << 48)
                } else {
                    plan
                },
                w.raw(),
            ],
            Config::default(),
        )
        .unwrap();
    if role == Role::Recovery {
        machine
            .contexts
            .provision_route(Route::Fault(domain), h)
            .unwrap();
    }
    machine.contexts.bootstrap(0, w).unwrap();
    (machine, w, h)
}
/// Builds a call that leaves `42` on the worker stack when callee entry cannot reserve its peak.
fn overflow_worker() -> Image {
    let mut worker = image(&[0x0400002a, 0x18000001, 0x16000001, 0x16000001], 1);
    worker.functions.push(Function {
        entry: 12,
        peak: 4,
        sig: c1_isa::Signature {
            params: vec![Ty::I64],
            results: vec![Ty::I64],
        },
        ..Default::default()
    });
    worker
}
/// A too-small plan or corrupted handle leaves the original stack limits and cannot authorize retry.
#[test]
fn insufficient_or_unauthenticated_backing_never_authorizes_retry() {
    for (limits, forged) in [((32, 48), false), ((40, 48), true)] {
        let worker = overflow_worker();
        let handler = recovery(&[
            0xe0320003, 0x02000001, 0x20000000, 0xe0300022, 0xe0320003, 0x02000001, 0x04000001,
            0xe0300051,
        ]);
        let (mut m, w, h) = fixture(&worker, &handler, limits, forged);
        m.step().unwrap();
        m.step().unwrap();
        for _ in 0..4 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&1));
        assert_eq!(m.cpu(w).unwrap().stack_limits(), (16, 24));
        assert_eq!(m.cpu(w).unwrap().stack, [42]);
        for _ in 0..4 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&1));
        assert_eq!(m.contexts.state(w), Some(State::Suspended));
    }
}

/// A deliberate trap with the overflow cause is not an authenticated entry failure, even with a valid plan.
#[test]
fn forged_trap_cannot_be_extended_or_retried() {
    let worker = image(&[0x04000018, 0x04000000, 0x1f000030], 2);
    let handler = recovery(&[
        0xe0320003, 0x02000001, 0x20000000, 0xe0300022, 0xe0320003, 0x02000001, 0x04000001,
        0xe0300051,
    ]);
    let (mut m, w, h) = fixture(&worker, &handler, (40, 48), false);
    for _ in 0..3 {
        m.step().unwrap();
    }
    for _ in 0..4 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&1));
    for _ in 0..4 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&1));
    assert_eq!(m.cpu(w).unwrap().stack_limits(), (16, 24));
    assert_eq!(m.cpu(w).unwrap().stack, [24, 0]);
}

/// An undersupplied extension faults at issue without changing either the handler's operands or the worker's limits.
#[test]
fn preissue_underflow_does_not_install_backing_or_consume_operands() {
    let worker = overflow_worker();
    let handler = recovery(&[0x02000001, 0xe0300022]);
    let (mut m, w, h) = fixture(&worker, &handler, (40, 48), false);
    m.step().unwrap();
    m.step().unwrap();
    m.step().unwrap();
    let before = m.cpu(h).unwrap().stack.clone();
    assert!(matches!(
        m.step().unwrap(),
        Step::Fault {
            fault: c1_isa::Fault { cause: 0x31, .. },
            ..
        }
    ));
    assert_eq!(m.cpu(h).unwrap().stack, before);
    assert_eq!(m.cpu(h).unwrap().pc, 4);
    assert_eq!(m.cpu(w).unwrap().stack_limits(), (16, 24));
}

/// One successful extension and resolution leave both the old plan and the old occurrence unusable.
#[test]
fn resolved_occurrence_and_consumed_plan_are_not_reusable() {
    let worker = overflow_worker();
    let handler = recovery(&[
        0xe0320003, 0x02000001, // keep event at local 2
        0x20000002, 0x20000000, 0xe0300022, 0x20000002, 0x20000000,
        0xe0300022, // duplicate plan
        0x20000002, 0x04000001, 0xe0300051, 0x20000002, 0x20000000, 0xe0300022, // stale event
        0x20000002, 0x04000001, 0xe0300051,
    ]);
    let (mut m, w, h) = fixture(&worker, &handler, (40, 48), false);
    m.step().unwrap();
    m.step().unwrap();
    for _ in 0..5 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&0));
    for (steps, status) in [(3, 1), (3, 0), (3, 1), (3, 1)] {
        for _ in 0..steps {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&status));
    }
    assert_eq!(m.cpu(w).unwrap().stack_limits(), (40, 48));
    assert_eq!(m.cpu(w).unwrap().stack, [42]);
}

/// Running extension code as an ordinary worker supplies no accepted occurrence and cannot alter the target.
#[test]
fn no_accepted_event_refuses_without_changing_worker() {
    let worker = overflow_worker();
    let handler = recovery(&[0xe0320003, 0x02000001, 0x20000000, 0xe0300022]);
    let (mut m, w, h) = fixture_role(&worker, &handler, (40, 48), false, Role::Worker);
    assert_eq!(
        m.contexts.switch(0, h),
        Transition::Transferred { from: w, to: h }
    );
    for _ in 0..4 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&1));
    assert_eq!(m.cpu(w).unwrap().stack_limits(), (16, 24));
    assert_eq!(m.cpu(w).unwrap().pc, 0);
}

/// Neither byte limit can shrink, break slot alignment or exceed the host budget during plan creation.
#[test]
fn plans_reject_shrink_misalignment_and_host_budget_overflow() {
    let worker = overflow_worker();
    let handler = recovery(&[0xe0300022]);
    let (mut m, w, _) = fixture(&worker, &handler, (40, 48), false);
    for limits in [
        (8, 48),
        (40, 16),
        (39, 48),
        (40, 47),
        (usize::MAX, 48),
        (16, 8 * 1024 * 1024 + 8),
    ] {
        assert!(m.provision_stack_extension(w, limits.0, limits.1).is_err());
        assert_eq!(m.cpu(w).unwrap().stack_limits(), (16, 24));
    }
}

/// Gives recovery code two 64-bit arguments for the extension handle and target worker.
fn recovery(words: &[u32]) -> Image {
    let mut handler = image(words, 16);
    handler.functions[0].sig.params = vec![Ty::I64; 2];
    handler
}

/// An IRQ-bracketed extension preserves the outer call; only resolution lets the retried inner call return `42`.
#[test]
fn accepted_entry_overflow_extends_then_native_resolve_retries_preserved_call() {
    let mut worker = image(
        &[
            0x0400002a, 0x18000001, 0x16000001, 0x18000002, 0x16000001, 0x16000001,
        ],
        1,
    );
    worker.functions.extend([
        Function {
            entry: 12,
            peak: 1,
            sig: c1_isa::Signature {
                params: vec![Ty::I64],
                results: vec![Ty::I64],
            },
            ..Default::default()
        },
        Function {
            entry: 20,
            peak: 4,
            sig: c1_isa::Signature {
                params: vec![Ty::I64],
                results: vec![Ty::I64],
            },
            ..Default::default()
        },
    ]);
    let mut handler = image(
        &[
            0xe0320003, 0x02000001, 0x20000000, 0xe0300022, 0x20000001,
            0xe0030000, // backing is not retry approval
            0xe0320003, 0x02000001, 0x04000001, 0xe0300051, 0x20000001, 0xe0030000,
        ],
        16,
    );
    handler.functions[0].sig.params = vec![Ty::I64; 2];
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let domain = contexts
        .provision_domain([
            Permission {
                power: Power::Schedule,
                scope: Scope::AllDomains,
            },
            Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            },
        ])
        .unwrap();
    let mut machine = Machine::new(contexts, Devices::new(1, 0).unwrap());
    let w = machine
        .provision(
            domain,
            ContextSpec::worker(1, 1, 1, 0),
            &worker,
            "run",
            &[],
            Config {
                operand_bytes: 16,
                control_bytes: 24,
                ..Default::default()
            },
        )
        .unwrap();
    let plan = machine.provision_stack_extension(w, 40, 48).unwrap();
    let h = machine
        .provision(
            domain,
            ContextSpec::worker(2, 2, 2, 0).with_role(Role::Recovery),
            &handler,
            "run",
            &[plan, w.raw()],
            Config::default(),
        )
        .unwrap();
    machine
        .contexts
        .provision_route(Route::Fault(domain), h)
        .unwrap();
    machine.contexts.bootstrap(0, w).unwrap();
    let irq = irq::Probe::install(&mut machine, domain);
    machine.step().unwrap();
    machine.step().unwrap();
    assert_eq!(machine.cpu(w).unwrap().depth, 1);
    assert!(matches!(
        machine.step().unwrap(),
        Step::Fault {
            fault: c1_isa::Fault {
                cause: 0x30,
                info0: 24,
                info1: 24,
                ..
            },
            ..
        }
    ));
    for _ in 0..3 {
        machine.step().unwrap();
    }
    assert_eq!(
        irq.around(&mut machine),
        Step::Instruction { context: h, pc: 12 }
    );
    assert_eq!(machine.cpu(h).unwrap().stack.last(), Some(&0));
    let cpu = machine.cpu(w).unwrap();
    assert_eq!((cpu.pc, cpu.fp, cpu.depth, cpu.function), (12, 0, 1, 1));
    assert_eq!(cpu.stack, [42]);
    for _ in 0..2 {
        machine.step().unwrap();
    }
    assert_eq!(machine.cpu(h).unwrap().stack.last(), Some(&1));
    assert_eq!(machine.contexts.current(0), Some(h));
    for _ in 0..3 {
        machine.step().unwrap();
    }
    assert_eq!(
        irq.around(&mut machine),
        Step::Instruction { context: h, pc: 36 }
    );
    assert_eq!(machine.cpu(h).unwrap().stack.last(), Some(&0));
    for _ in 0..2 {
        machine.step().unwrap();
    }
    assert_eq!(machine.contexts.current(0), Some(w));
    machine.step().unwrap();
    assert_eq!(machine.cpu(w).unwrap().depth, 2);
    machine.step().unwrap();
    machine.step().unwrap();
    assert_eq!(machine.cpu(w).unwrap().pc, 8);
    assert_eq!(machine.cpu(w).unwrap().stack, [42]);
}
