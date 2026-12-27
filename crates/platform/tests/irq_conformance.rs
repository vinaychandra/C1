//! Interrupt delivery, latched event reads and stale return targets.
//!
//! The remote-core adapter executes selected worker instructions in serialized
//! steps, not simultaneously with the core that owns the controller.

use c1_cpu::Config;
use c1_isa::{Function, Image};
use c1_platform::{contexts::*, devices::*, machine::*};

/// Wraps a raw, zero-argument handler or worker with spare stack capacity.
fn image(words: &[u32]) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    image.functions.push(Function {
        peak: 64,
        ..Default::default()
    });
    image.exports.insert("run".into(), 0);
    image
}
/// Configures two logical cores and a domain that may enable IRQs on core 0.
fn base<'a>() -> (Machine<'a>, DomainId) {
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES; 2]);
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
    (Machine::new(contexts, Devices::new(2, 0).unwrap()), domain)
}
/// Provisions a zero-argument resident with the selected role and stack IDs.
fn resident<'a>(
    m: &mut Machine<'a>,
    d: DomainId,
    n: u64,
    role: Role,
    code: &'a Image,
) -> ContextId {
    m.provision(
        d,
        ContextSpec::worker(n, n, n, 0).with_role(role),
        code,
        "run",
        &[],
        Config::default(),
    )
    .unwrap()
}
/// Assigns the controller bank, enables both sources and returns its handle.
fn controller(m: &mut Machine<'_>, d: DomainId) -> u64 {
    let token = m
        .devices
        .assign_bank(
            Bank::Controller,
            d.raw(),
            0..0x20000,
            BankRights::READ_WRITE,
        )
        .unwrap();
    for source in 0..2 {
        m.devices
            .write(d.raw(), token, 0x10008 + source * 16, 4, 1)
            .unwrap();
    }
    token
}
/// Reads the source's enabled, pending and servicing bits without claiming it.
fn state(m: &mut Machine<'_>, d: DomainId, token: u64, source: u64) -> u64 {
    m.devices
        .read(d.raw(), token, 0x10004 + source * 16, 4)
        .unwrap()
}

/// Only successful dispatch opens delivery; faults in the IRQ path leave its claim active.
#[test]
fn q1_masked_refusal_successful_dispatch_and_nested_fault_keep_controller_state() {
    let worker = image(&[0x04000000, 0xe0030000, 0xe0310000]);
    let target = image(&[0x04000055]);
    let irq = image(&[0x1e000000]); // native UNREACHABLE
    let recovery = image(&[0x1e000000]);
    let (mut m, d) = base();
    let w = resident(&mut m, d, 1, Role::Worker, &worker);
    let s = resident(&mut m, d, 2, Role::Worker, &target);
    let h = resident(&mut m, d, 3, Role::Irq(0), &irq);
    let r = resident(&mut m, d, 4, Role::Recovery, &recovery);
    m.contexts.provision_route(Route::Scheduler(w), s).unwrap();
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.provision_route(Route::Fault(d), r).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let ctl = controller(&mut m, d);
    m.devices.pend(0);
    m.step().unwrap();
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(m.contexts.masks(0), Some((false, false)));
    assert_eq!(state(&mut m, d, ctl, 0), 3);
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred { from: w, to: s })
    );
    assert_eq!(m.contexts.masks(0), Some((true, false)));
    assert_eq!(state(&mut m, d, ctl, 0), 3);
    assert_eq!(
        m.step().unwrap(),
        Step::Interrupt {
            from: s,
            to: h,
            source: 0
        }
    );
    assert_eq!(m.cpu(s).unwrap().pc, 0);
    m.devices.pend(1);
    assert!(
        matches!(m.step().unwrap(), Step::Fault { context, transition: Transition::Transferred { from, to }, .. } if context == h && from == h && to == r)
    );
    assert_eq!(m.contexts.masks(0), Some((true, true)));
    assert_eq!(state(&mut m, d, ctl, 0), 5);
    assert_eq!(state(&mut m, d, ctl, 1), 3);
    assert!(
        matches!(m.step().unwrap(), Step::Fault { context, transition: Transition::Fatal(11), .. } if context == r)
    );
    assert_eq!(m.devices.stop(), Some(Stop::Fatal(11)));
    assert!(m.devices.ia());
    assert_eq!(m.step().unwrap(), Step::Stopped);
    assert_eq!(m.cpu(s).unwrap().pc, 0);
}

/// Unsupported remote steps leave PC, stack, residency and interrupt masks untouched.
#[test]
fn remote_adapter_rejects_out_of_scope_issue_without_changing_resident() {
    for (word, role) in [
        (0xe0320001, Role::Worker),
        (0x04000001, Role::Recovery),
        (0x04000001, Role::Worker),
    ] {
        let code = image(&[word]);
        let (mut m, d) = base();
        let w = resident(&mut m, d, 1, role, &code);
        m.contexts.bootstrap(1, w).unwrap();
        if role == Role::Worker && word == 0x04000001 {
            m.inject_fetch_failure(w, 0).unwrap();
        }
        assert!(m.step_remote(0).is_err());
        assert!(m.step_remote(2).is_err());
        assert!(m.step_remote(1).is_err());
        assert_eq!(m.cpu(w).unwrap().pc, 0);
        assert!(m.cpu(w).unwrap().stack.is_empty());
        assert_eq!(m.contexts.current(1), Some(w));
        assert_eq!(m.contexts.masks(1), Some((false, false)));
        assert!(!m.devices.ia());
    }
}

/// A feature mismatch retires the switch with status but leaves the target suspended.
#[test]
fn remote_switch_checks_core_features_and_preserves_mask_on_refusal() {
    let target_code = image(&[0x04000055]);
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES, 0]);
    let d = contexts
        .provision_domain([Permission {
            power: Power::Schedule,
            scope: Scope::AllDomains,
        }])
        .unwrap();
    let mut m = Machine::new(contexts, Devices::new(2, 0).unwrap());
    let target = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 1, c1_isa::BULK),
            &target_code,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let code = image(&[
        0x04000000 | u32::try_from(target.raw()).unwrap(),
        0xe0030000,
    ]);
    let scheduler = resident(&mut m, d, 2, Role::Worker, &code);
    m.contexts.bootstrap(1, scheduler).unwrap();
    m.step_remote(1).unwrap();
    assert_eq!(
        m.step_remote(1).unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(m.cpu(scheduler).unwrap().stack, [1]);
    assert_eq!(m.cpu(scheduler).unwrap().pc, 8);
    assert_eq!(m.contexts.masks(1), Some((false, false)));
    assert_eq!(m.contexts.state(target), Some(State::Suspended));
    assert_eq!(m.cpu(target).unwrap().pc, 0);
    assert!(m.step_remote(1).is_err()); // out-of-image fetch does not issue
    assert_eq!(m.cpu(scheduler).unwrap().pc, 8);
}

/// A real remote underflow transfers to recovery without activating or stopping core 0.
#[test]
fn remote_cpu_fault_is_routed_on_remote_core_without_touching_controller() {
    let code = image(&[0x02000001]); // real Cpu operand underflow
    let recovery = image(&[0x04000055]);
    let (mut m, d) = base();
    let w = resident(&mut m, d, 1, Role::Worker, &code);
    let r = resident(&mut m, d, 2, Role::Recovery, &recovery);
    m.contexts.provision_route(Route::Fault(d), r).unwrap();
    m.contexts.bootstrap(1, w).unwrap();
    let Step::Fault {
        context,
        fault,
        transition,
    } = m.step_remote(1).unwrap()
    else {
        panic!("expected native fault")
    };
    assert_eq!(context, w);
    assert_eq!((fault.pc, fault.cause), (0, 0x31));
    assert_eq!(transition, Transition::Transferred { from: w, to: r });
    assert_eq!(m.contexts.current(1), Some(r));
    assert_eq!(m.contexts.current(0), None);
    assert_eq!(m.cpu(w).unwrap().pc, 0);
    assert!(!m.devices.ia());
    assert_eq!(m.devices.stop(), None);
    assert!(m.step_remote(1).is_err()); // recovery execution outside this adapter
}

/// Back-to-back claims resume the handler after its return, without advancing the worker.
#[test]
fn q5_pending_before_final_dispatch_runs_saved_handler_successor() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001, 0x04000055]);
    // Read captured source; complete; IRQ_RETURN; clean saved success and loop.
    let irq = image(&[
        0x04000001, 0x04000008, 0xe0320001, 0x02000001, 0xe0330006, 0x02000001, 0xe0310002,
        0x02000001, 0x10fffff8,
    ]);
    let (mut m, d) = base();
    let w = resident(&mut m, d, 1, Role::Worker, &worker);
    let h = resident(&mut m, d, 2, Role::Irq(0), &irq);
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let ctl = controller(&mut m, d);
    assert_eq!(ctl, 1);
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    for episode in 0..16 {
        let source = episode % 2;
        assert_eq!(
            m.step().unwrap(),
            Step::Interrupt {
                from: w,
                to: h,
                source
            }
        );
        assert_eq!(m.cpu(w).unwrap().pc, 12);
        if episode != 0 {
            assert_eq!(m.cpu(h).unwrap().pc, 28);
            assert_eq!(m.cpu(h).unwrap().stack, [0]);
            m.step().unwrap(); // remove saved successful dispatch result
            m.step().unwrap(); // branch to persistent loop head
        }
        assert!(m.cpu(h).unwrap().stack.is_empty());
        for _ in 0..6 {
            m.step().unwrap();
        }
        assert_eq!(state(&mut m, d, ctl, source.into()), 1);
        if episode != 15 {
            m.devices.pend(1 - source);
        }
        // The second source is pending BEFORE successful final dispatch.
        assert_eq!(
            m.step().unwrap(),
            Step::Transition(Transition::Transferred { from: h, to: w })
        );
        assert_eq!(m.cpu(w).unwrap().pc, 12);
        assert_eq!(m.cpu(h).unwrap().stack, [0]);
    }
    m.step().unwrap();
    assert_eq!(m.cpu(w).unwrap().stack, [0x55]);
}

/// Re-pending the completed source exposes even a same-source claim during an event read.
#[test]
fn q6_event_reads_have_no_claim_or_completion_effects() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001, 0x04000055]);
    let irq = image(&[
        0xe0320001, 0x02000002, 0x04000001, 0x04000008, 0x04000000, 0xe0330006, 0x02000001,
        0xe0320001, 0x02000002, 0xe0320001, 0x02000002, 0xe0310002,
    ]);
    let (mut m, d) = base();
    let w = resident(&mut m, d, 1, Role::Worker, &worker);
    let h = resident(&mut m, d, 2, Role::Irq(0), &irq);
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let ctl = controller(&mut m, d);
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    m.step().unwrap();
    assert!(m.cpu(h).unwrap().stack.is_empty()); // no event operands pushed
    assert_eq!(state(&mut m, d, ctl, 0), 5); // exactly the accepted source servicing
    m.step().unwrap();
    assert_eq!(m.cpu(h).unwrap().stack, [0, 0]);
    assert_eq!(state(&mut m, d, ctl, 0), 5); // read did not complete
    m.devices.pend(1);
    for _ in 0..5 {
        m.step().unwrap();
    }
    assert_eq!(state(&mut m, d, ctl, 0), 1); // native explicit completion
    m.devices.pend(0); // re-pend the SAME source: an extra claim would clear this
    for _ in 0..5 {
        m.step().unwrap();
        if matches!(m.cpu(h).unwrap().pc, 32 | 40) {
            assert_eq!(m.cpu(h).unwrap().stack, [0, 0]);
        }
        assert_eq!(state(&mut m, d, ctl, 0), 3);
        assert_eq!(state(&mut m, d, ctl, 1), 3);
        assert_eq!(m.devices.read(d.raw(), ctl, 12, 4).unwrap(), 0); // duplicate complete sets error
        assert_eq!(m.devices.irq_event(true).unwrap().source(), 0);
    }
    assert!(m.cpu(h).unwrap().stack.is_empty());
    m.step().unwrap();
    assert_eq!(
        m.step().unwrap(),
        Step::Interrupt {
            from: w,
            to: h,
            source: 1
        }
    );
    assert_eq!(state(&mut m, d, ctl, 0), 3);
    assert_eq!(state(&mut m, d, ctl, 1), 5);
    assert_eq!(m.cpu(w).unwrap().pc, 12);
}

/// Remote execution invalidates the IRQ return target, even if that worker later suspends again.
#[test]
fn q4_native_remote_activation_and_resuspension_stale_return() {
    let worker = image(&[
        0x04000001, 0xe0010000, 0x02000001, 0x04000029, 0x04000001, 0x086a0000, 0xe0310000,
    ]);
    let irq = image(&[0xe0310002, 0x02000001, 0xe0310003]);
    let idle_code = image(&[0x04000077]);
    let (mut m, d) = base();
    let w = resident(&mut m, d, 1, Role::Worker, &worker);
    let h = resident(&mut m, d, 2, Role::Irq(0), &irq);
    // The admitted opaque reference is encoded by the trusted host, not a guessed ID.
    let scheduler = image(&[
        0x04000000 | u32::try_from(w.raw()).unwrap(),
        0xe0030000,
        0x02000001,
        0x04000063,
    ]);
    let s = resident(&mut m, d, 3, Role::Worker, &scheduler);
    let idle = resident(&mut m, d, 4, Role::Idle(0), &idle_code);
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.provision_route(Route::Scheduler(w), s).unwrap();
    m.contexts.provision_route(Route::Idle(0), idle).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    m.contexts.bootstrap(1, s).unwrap();
    let ctl = controller(&mut m, d);
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    assert_eq!(
        m.step().unwrap(),
        Step::Interrupt {
            from: w,
            to: h,
            source: 0
        }
    );
    assert_eq!(m.cpu(w).unwrap().pc, 12);
    assert_eq!(
        m.step_remote(1).unwrap(),
        Step::Instruction { context: s, pc: 0 }
    );
    assert_eq!(
        m.step_remote(1).unwrap(),
        Step::Transition(Transition::Transferred { from: s, to: w })
    );
    for pc in [12, 16, 20] {
        assert_eq!(
            m.step_remote(1).unwrap(),
            Step::Instruction { context: w, pc }
        );
    }
    assert_eq!(m.cpu(w).unwrap().stack, [42]);
    assert_eq!(
        m.step_remote(1).unwrap(),
        Step::Transition(Transition::Transferred { from: w, to: s })
    );
    assert_eq!(m.cpu(w).unwrap().pc, 28);
    assert_eq!(m.cpu(w).unwrap().stack, [42, 0]);
    assert_eq!(m.contexts.state(w), Some(State::Suspended));
    assert_eq!(m.cpu(s).unwrap().pc, 8);
    m.step_remote(1).unwrap();
    m.step_remote(1).unwrap();
    assert_eq!(m.cpu(s).unwrap().stack, [99]);
    m.devices.pend(1);
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(m.cpu(h).unwrap().stack, [1]);
    assert_eq!(m.contexts.masks(0), Some((true, true)));
    assert_eq!(state(&mut m, d, ctl, 0), 5);
    assert_eq!(state(&mut m, d, ctl, 1), 3);
    m.step().unwrap();
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred { from: h, to: idle })
    );
    assert_eq!(
        m.step().unwrap(),
        Step::Interrupt {
            from: idle,
            to: h,
            source: 1
        }
    );
    assert_eq!(m.cpu(idle).unwrap().pc, 0);
    assert_eq!(m.cpu(w).unwrap().stack, [42, 0]);
}
