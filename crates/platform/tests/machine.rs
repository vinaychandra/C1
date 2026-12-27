//! Native machine boundaries between instruction commit, scheduling, IRQ delivery
//! and fault recovery. The tests observe the returned step together with each
//! context's saved PC, operand stack and protected event state.

use c1_cpu::Config;
use c1_isa::{Function, Image};
use c1_platform::{contexts::*, devices::*, machine::*};

/// Builds a zero-argument native entry with generous stack headroom for boundary tests.
fn image(words: &[u32]) -> Image {
    let mut i = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 64,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i
}
/// Boots a worker, installs a separate core-zero handler and returns the controller and timer assignments.
fn fixture<'a>(
    worker: &'a Image,
    irq: &'a Image,
) -> (Machine<'a>, ContextId, ContextId, u64, u64, DomainId) {
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c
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
    let mut m = Machine::new(c, Devices::new(2, 0).unwrap());
    let w = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            worker,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let h = m
        .provision(
            d,
            ContextSpec::worker(2, 2, 2, 0).with_role(Role::Irq(0)),
            irq,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let ctl = m
        .devices
        .assign_bank(
            Bank::Controller,
            d.raw(),
            0..0x20000,
            BankRights::READ_WRITE,
        )
        .unwrap();
    let timer = m
        .devices
        .assign_bank(Bank::Timer, d.raw(), 0..0x10000, BankRights::READ_WRITE)
        .unwrap();
    for source in 0..2 {
        m.devices
            .write(d.raw(), ctl, 0x10008 + source * 16, 4, 1)
            .unwrap();
    }
    (m, w, h, ctl, timer, d)
}
/// A null worker handle yields a refusal at the successor PC and preserves the sentinel beneath it.
#[test]
fn fault_accept_refuses_null_without_fault_or_operand_leak() {
    let worker = image(&[0x04000007, 0x04000000, 0xe0300050]);
    let irq = handler();
    let (mut m, w, _, _, _, _) = fixture(&worker, &irq);
    for _ in 0..3 {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    assert_eq!(m.cpu(w).unwrap().stack, [7, 1]);
    assert_eq!(m.cpu(w).unwrap().pc, 12);
}

/// Faults at the same PC in shared code still identify different instances, including after delayed acceptance.
#[test]
fn m7_two_instances_sharing_code_survive_delayed_acceptance() {
    for mapped in [false, true] {
        m7_case(mapped);
    }
}

/// Runs two identical load faults with private or mapped RAM while recovery keeps the first event across a yield.
fn m7_case(mapped: bool) {
    let mut code = image(&[0x04010000, 0x40000000]);
    code.memories.push(c1_isa::Memory {
        min: 1,
        ..Default::default()
    });
    let mut recovery = image(&[
        0xe0320005, 0xe0310000, // read first instance and yield
        0xe0320005, 0xe0320003, 0x02000001, 0x04000000, 0xe0300051, // reread, retire A
        0x20000000, 0xe0300050, 0xe0320005, // accept B and read its instance
        0x20000000, 0xe0300050, // duplicate acceptance must fail
    ]);
    recovery.functions[0].sig.params = vec![c1_isa::Ty::I64];
    let mut scheduler = image(&[0xe0320005, 0x20000000, 0xe0030000, 0x20000001, 0xe0030000]);
    scheduler.functions[0].sig.params = vec![c1_isa::Ty::I64; 2];
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let manager = c
        .provision_domain([Permission {
            power: Power::Schedule,
            scope: Scope::AllDomains,
        }])
        .unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
    let spec = |n| ContextSpec::worker(n, n, n, 0);
    let mut worker = |n| {
        if mapped {
            use c1_platform::ownership::{AddressWidth, Rights};
            let actor = m.memory_domain(d).unwrap();
            let mem = m
                .ownership_mut()
                .create_memory(actor, AddressWidth::I32, 1, 1, false)
                .unwrap();
            let binding = m
                .ownership_mut()
                .bind_memory(actor, mem, Rights::RW)
                .unwrap();
            m.provision_mapped(d, spec(n), &code, "run", &[], Config::default(), &[binding])
                .unwrap()
        } else {
            m.provision(d, spec(n), &code, "run", &[], Config::default())
                .unwrap()
        }
    };
    let a = worker(1);
    let b = worker(2);
    let h = m
        .provision(
            d,
            spec(3).with_role(Role::Recovery),
            &recovery,
            "run",
            &[b.raw()],
            Config::default(),
        )
        .unwrap();
    let s = m
        .provision(
            manager,
            spec(4),
            &scheduler,
            "run",
            &[b.raw(), h.raw()],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Fault(d), h).unwrap();
    m.contexts.provision_route(Route::Scheduler(h), s).unwrap();
    m.contexts.provision_route(Route::Scheduler(b), s).unwrap();
    m.contexts.bootstrap(0, a).unwrap();
    for (worker, target) in [(a, h), (b, s)] {
        assert_eq!(m.contexts.current(0), Some(worker));
        m.step().unwrap();
        let Step::Fault { fault, .. } = m.step().unwrap() else {
            panic!("expected bounds fault")
        };
        assert_eq!((fault.pc, fault.cause, fault.info0), (4, 0x20, 65536));
        assert_eq!(m.contexts.current(0), Some(target));
        if worker == a {
            m.step().unwrap();
            assert_eq!(m.cpu(h).unwrap().stack[2], 0);
            m.step().unwrap();
            m.step().unwrap();
            assert_eq!(&m.cpu(s).unwrap().stack[2..], &[0, 1]);
            m.step().unwrap();
            m.step().unwrap();
        }
    }
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.contexts.current(0), Some(h));
    for _ in 0..10 {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    let stack = &m.cpu(h).unwrap().stack;
    let (first, second) = (stack[1], stack[8]);
    assert_ne!(first, second);
    for token in [first, second] {
        assert!(![0, a.raw(), b.raw(), h.raw(), s.raw()].contains(&token));
    }
    assert_eq!(stack, &[b.raw(), first, 0, 0, first, 0, 0, 0, second, 0, 1]);
    assert_eq!(m.contexts.state(a), Some(State::Terminated));
    assert_eq!(
        m.contexts.event_read(0, EventField::Worker),
        EventRead::success(b.raw())
    );
}

/// An unknown selector faults as illegal even with an empty stack, and reports the raw instruction word.
#[test]
fn invalid_system_selector_precedes_stack_access() {
    let worker = image(&[0xe0330008]);
    let irq = handler();
    let (mut m, w, _, _, _, _) = fixture(&worker, &irq);
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("expected illegal")
    };
    assert_eq!(fault.cause, 0);
    assert_eq!(fault.info0, 0xe0330008);
    assert_eq!(m.cpu(w).unwrap().pc, 0);
    assert!(m.cpu(w).unwrap().stack.is_empty());
}

/// A pending IRQ runs before the out-of-range fetch, which still faults at the saved worker PC after return.
#[test]
fn pending_irq_precedes_next_fetch_fault() {
    let worker = image(&[0x04000001, 0xe0010000]);
    let irq = handler();
    let (mut m, w, _, _, _, _) = fixture(&worker, &irq);
    m.step().unwrap();
    m.step().unwrap();
    m.devices.pend(0);
    assert!(matches!(
        m.step().unwrap(),
        Step::Interrupt { source: 0, .. }
    ));
    for _ in 0..12 {
        m.step().unwrap();
    }
    let Step::Fault { fault, context, .. } = m.step().unwrap() else {
        panic!("expected fetch fault")
    };
    assert_eq!(context, w);
    assert_eq!((fault.pc, fault.cause), (8, 0x60));
}

/// A foreign worker cannot use the previous domain's bank handle or change interrupt enable without authority.
#[test]
fn device_owner_is_actual_current_context_domain() {
    let worker = image(&[0x01000000]);
    let irq = handler();
    let foreign = image(&[0x04000001, 0x04000000, 0xe0330002, 0x04000001, 0xe0010000]);
    let (mut m, _, _, _, _, _) = fixture(&worker, &irq);
    let d = m.contexts.provision_domain([]).unwrap();
    let f = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0),
            &foreign,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    assert!(matches!(
        m.contexts.switch(0, f),
        Transition::Transferred { .. }
    ));
    for _ in 0..3 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(f).unwrap().stack, vec![0, 1]);
    assert!(m.devices.ie()); // The successful dispatch enabled delivery.
    m.step().unwrap();
    assert!(matches!(m.step().unwrap(), Step::Fault { .. }));
    assert_eq!(m.devices.stop(), Some(Stop::Fatal(0x0c)));
    assert_eq!(m.contexts.masks(0), Some((false, false)));
    assert!(!m.devices.ie());
    assert_eq!(m.cpu(f).unwrap().pc, 16);
}

/// With no room for yield status, the worker faults at yield and the scheduler never starts.
#[test]
fn status_space_is_checked_before_handoff() {
    let mut worker = image(&[0xe0310000]);
    worker.functions[0].peak = 0;
    let recovery = image(&[0xe0320000]);
    let scheduler = image(&[0x01000000]);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let w = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &worker,
            "run",
            &[],
            Config {
                operand_bytes: 0,
                ..Config::default()
            },
        )
        .unwrap();
    let s = m
        .provision(
            d,
            ContextSpec::worker(2, 2, 2, 0),
            &scheduler,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let r = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Scheduler(w), s).unwrap();
    m.contexts.provision_route(Route::Fault(d), r).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("expected overflow")
    };
    assert_eq!((fault.cause, fault.info0), (0x30, 8));
    assert_eq!(m.cpu(w).unwrap().pc, 0);
    assert_eq!(m.contexts.current(0), Some(r));
    assert_eq!(m.cpu(s).unwrap().pc, 0);
}

/// A handler fetch failure reports an instruction-bus fault and keeps the IRQ active when retry is refused.
#[test]
fn injected_fetch_reports_instruction_bus_source_and_requires_repair() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001]);
    let irq = handler();
    let recovery = image(&[0xe0320003, 0x02000001, 0x04000001, 0xe0300051, 0xe0310004]);
    let (mut m, _, h, _, _, d) = fixture(&worker, &irq);
    let r = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Fault(d), r).unwrap();
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    m.step().unwrap();
    m.inject_fetch_failure(h, 0).unwrap();
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("expected fetch fault")
    };
    assert_eq!(fault.info1, 5 | (2 << 3) | (1 << 6) | (1 << 8) | (3 << 16));
    for _ in 0..5 {
        m.step().unwrap();
    }
    assert_eq!(m.contexts.current(0), Some(r));
    assert_eq!(m.cpu(r).unwrap().stack, vec![1, 1]);
    assert!(m.confirm_fetch_repair(0).is_err());
    assert_eq!(m.cpu(h).unwrap().pc, 0);
    assert!(m.devices.ia());
}

/// Yield commits the caller's successor before an unbacked destination stops the simulated core.
#[test]
fn missing_resident_destination_is_contained_not_a_host_error() {
    let worker = image(&[0xe0310000]);
    let irq = handler();
    let (mut m, w, _, _, _, d) = fixture(&worker, &irq);
    let unbacked = m
        .contexts
        .provision_context(d, ContextSpec::worker(3, 3, 3, 0))
        .unwrap();
    m.contexts
        .provision_route(Route::Scheduler(w), unbacked)
        .unwrap();
    m.step().unwrap();
    assert_eq!(m.cpu(w).unwrap().pc, 4);
    assert_eq!(m.step().unwrap(), Step::Stopped);
    assert_eq!(m.devices.stop(), Some(Stop::Fatal(4)));
}

/// Stale IRQ return keeps the active mask; `IRQ.SCHEDULE` lets the next IRQ arrive before idle fetch.
#[test]
fn stale_irq_suspension_refuses_then_schedule_accepts_pending_before_fetch() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001, 0x04000077]);
    let irq = image(&[0xe0310002, 0x02000001, 0xe0320001, 0x02000002, 0xe0310003]);
    let scheduler = image(&[0x01000000]);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES; 2]);
    let d = c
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
    let mut m = Machine::new(c, Devices::new(2, 0).unwrap());
    let w = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &worker,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let h = m
        .provision(
            d,
            ContextSpec::worker(2, 2, 2, 0).with_role(Role::Irq(0)),
            &irq,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let s = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0),
            &scheduler,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let idle = m
        .provision(
            d,
            ContextSpec::worker(4, 4, 4, 0).with_role(Role::Idle(0)),
            &scheduler,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.provision_route(Route::Idle(0), idle).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    m.contexts.bootstrap(1, s).unwrap();
    let ctl = m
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
            .write(d.raw(), ctl, 0x10008 + source * 16, 4, 1)
            .unwrap();
    }
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    m.step().unwrap();
    // Serialized remote context transitions, not a claim of second-core CPU execution.
    assert!(matches!(
        m.contexts.switch(1, w),
        Transition::Transferred { .. }
    ));
    assert!(matches!(
        m.contexts.switch(1, s),
        Transition::Transferred { .. }
    ));
    m.devices.pend(1);
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(m.cpu(h).unwrap().stack, vec![1]);
    assert_eq!(m.contexts.masks(0), Some((true, true)));
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.cpu(h).unwrap().stack, vec![0, 0]);
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.contexts.current(0), Some(idle));
    assert!(matches!(
        m.step().unwrap(),
        Step::Interrupt { source: 1, .. }
    ));
    assert_eq!(m.cpu(idle).unwrap().pc, 0);
    assert_eq!(m.cpu(w).unwrap().pc, 12);
}

/// A second fault in recovery stops the core without ending the active controller episode.
#[test]
fn recovery_fault_is_fatal_without_completing_source() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001]);
    let irq = image(&[0x1e000000]);
    let recovery = image(&[0x1e000000]);
    let (mut m, _, h, ctl, _, d) = fixture(&worker, &irq);
    let r = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Fault(d), r).unwrap();
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.devices.read(d.raw(), ctl, 0x10004, 4).unwrap() & 4, 4);
    assert!(matches!(
        m.step().unwrap(),
        Step::Fault {
            transition: Transition::Fatal(11),
            ..
        }
    ));
    assert_eq!(m.devices.stop(), Some(Stop::Fatal(11)));
    assert!(m.devices.ia());
    assert_eq!(m.contexts.state(h), Some(State::Terminated));
    assert_eq!(m.step().unwrap(), Step::Stopped);
}

/// Successful switch or yield enables delivery, so a pending IRQ arrives before the destination's first instruction.
#[test]
fn masked_dispatch_delivers_pending_irq_before_target_fetch() {
    for is_switch in [true, false] {
        let worker = if is_switch {
            image(&[0x04000004, 0xe0030000])
        } else {
            image(&[0xe0310000])
        };
        let irq = handler();
        let scheduler = image(&[0x0400002a]);
        let (mut m, w, h, _, _, d) = fixture(&worker, &irq);
        let s = m
            .provision(
                d,
                ContextSpec::worker(3, 3, 3, 0),
                &scheduler,
                "run",
                &[],
                Config::default(),
            )
            .unwrap();
        assert_eq!(s.raw(), 4);
        m.contexts.provision_route(Route::Scheduler(w), s).unwrap();
        if is_switch {
            m.step().unwrap();
        }
        assert!(!m.devices.ie());
        m.devices.pend(1);
        assert_eq!(
            m.step().unwrap(),
            Step::Transition(Transition::Transferred { from: w, to: s })
        );
        assert_eq!(m.contexts.masks(0), Some((true, false)));
        assert!(m.devices.ie());
        assert_eq!(
            m.step().unwrap(),
            Step::Interrupt {
                from: s,
                to: h,
                source: 1
            }
        );
        assert_eq!(m.cpu(s).unwrap().pc, 0);
        assert!(m.cpu(s).unwrap().stack.is_empty());
    }
}

/// With a pending source, refused switch and yield leave both delivery masks and the current context unchanged.
#[test]
fn refused_dispatch_leaves_mask_and_pending_source_unchanged() {
    let worker = image(&[0x04000000, 0xe0030000, 0xe0310000]);
    let irq = handler();
    let (mut m, w, _, _, _, _) = fixture(&worker, &irq);
    m.devices.pend(1);
    m.step().unwrap();
    for _ in 0..2 {
        assert_eq!(
            m.step().unwrap(),
            Step::Transition(Transition::Stayed(Status::Unavailable))
        );
        assert_eq!(m.contexts.masks(0), Some((false, false)));
        assert!(m.devices.wait_ready());
        assert_eq!(m.contexts.current(0), Some(w));
    }
}

/// Each successful handoff saves zero status at the caller's own successor, letting the worker resume past switch.
#[test]
fn real_switch_and_yield_preserve_saved_success_results() {
    let worker = image(&[0x04000004, 0xe0030000, 0x02000001, 0x04000025]);
    let irq = handler();
    let scheduler = image(&[0xe0310000]);
    let (mut m, w, _, _, _, d) = fixture(&worker, &irq);
    let s = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0),
            &scheduler,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    assert_eq!(s.raw(), 4); // exact trusted reference encoded above
    m.contexts.provision_route(Route::Scheduler(s), w).unwrap();
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.contexts.current(0), Some(s));
    assert_eq!(
        (m.cpu(w).unwrap().pc, m.cpu(w).unwrap().stack.clone()),
        (8, vec![0])
    );
    m.step().unwrap();
    assert_eq!(m.contexts.current(0), Some(w));
    assert_eq!(
        (m.cpu(s).unwrap().pc, m.cpu(s).unwrap().stack.clone()),
        (4, vec![0])
    );
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.cpu(w).unwrap().stack, vec![37]);
}

/// A revoked device write and IRQ-only operations issued by a worker return refusals without claiming an interrupt.
#[test]
fn device_denial_and_role_refusals_have_no_side_effects() {
    let worker = image(&[
        0x04000001, 0x04000008, 0x04000000, 0xe0330006, 0xe0310002, 0xe0310003, 0xe0310004,
        0xe0320001,
    ]);
    let irq = handler();
    let (mut m, w, _, ctl, _, _) = fixture(&worker, &irq);
    m.devices.revoke_assignment(ctl);
    for _ in 0..8 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(w).unwrap().stack, vec![1, 1, 1, 1, 0, 1]);
    assert_eq!(m.cpu(w).unwrap().pc, 32);
    assert!(!m.devices.ia());
}

/// An IRQ at callee entry preserves the saved return so the caller resumes and computes `36`.
#[test]
fn irq_preserves_private_nested_call_frame() {
    let mut worker = image(&[
        0x04000001, 0xe0010000, 0x02000001, 0x18000001, 0x04000003, 0x086c0000, 0x01000000,
        0x0400000c, 0x16000001,
    ]);
    worker.functions.push(Function {
        entry: 28,
        peak: 1,
        ..Default::default()
    });
    let irq = handler();
    let (mut m, w, _, _, _, _) = fixture(&worker, &irq);
    for _ in 0..4 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(w).unwrap().depth, 1);
    m.devices.pend(0);
    m.step().unwrap();
    for _ in 0..12 {
        m.step().unwrap();
    }
    assert_eq!((m.cpu(w).unwrap().pc, m.cpu(w).unwrap().depth), (28, 1));
    for _ in 0..4 {
        m.step().unwrap();
    }
    assert_eq!((m.cpu(w).unwrap().pc, m.cpu(w).unwrap().depth), (24, 0));
    assert_eq!(m.cpu(w).unwrap().stack, vec![36]);
}

/// A wrong-width controller read preserves its PC and operands and passes physical diagnostics to recovery.
#[test]
fn device_fault_has_precise_operands_and_physical_diagnostics() {
    let worker = image(&[0x04000001, 0x04000000, 0xe0330003]); // controller requires 4, not 8
    let irq = handler();
    let recovery = image(&[0xe0320002]);
    let (mut m, w, _, _, _, d) = fixture(&worker, &irq);
    let r = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Fault(d), r).unwrap();
    m.step().unwrap();
    m.step().unwrap();
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("expected physical fault")
    };
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (8, 0x60, 0, 1 | (3 << 3) | (0x11 << 8) | (5 << 16))
    );
    assert_eq!(m.cpu(w).unwrap().stack, vec![1, 0]);
    assert_eq!(m.cpu(w).unwrap().pc, 8);
    m.step().unwrap();
    assert_eq!(m.cpu(r).unwrap().stack, vec![fault.info1, 0]);
}

/// With interrupts masked, idle wait sees a new pending source but neither claims it nor changes the mask.
#[test]
fn idle_wait_is_mask_independent_and_does_not_claim() {
    let worker = image(&[0x01000000]);
    let irq = handler();
    let idle = image(&[0xe0000000, 0xe0000000]);
    let (mut m, _, _, _, _, d) = fixture(&worker, &irq);
    let i = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Idle(0)),
            &idle,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.switch(0, i);
    // The idle loop masks delivery across its final work check and WAIT.
    m.contexts.exchange_ie(0, 0).unwrap();
    assert!(matches!(m.step().unwrap(), Step::Wait { ready: false, .. }));
    m.devices.pend(0);
    assert!(matches!(m.step().unwrap(), Step::Wait { ready: true, .. }));
    assert_eq!(m.cpu(i).unwrap().pc, 8);
    assert!(!m.devices.ia());
    assert!(!m.devices.ie());
    assert_eq!(m.cpu(i).unwrap().stack, vec![]);
}

/// A return from the root terminates the worker and transfers to the bound idle context.
#[test]
fn root_return_retires_instead_of_reexecuting_completed_cpu() {
    let worker = image(&[0x16000000]);
    let irq = handler();
    let idle = image(&[0xe0000000]);
    let (mut m, w, _, _, _, d) = fixture(&worker, &irq);
    let i = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Idle(0)),
            &idle,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Idle(0), i).unwrap();
    m.step().unwrap();
    assert_eq!(m.contexts.state(w), Some(State::Terminated));
    assert_eq!(m.contexts.current(0), Some(i));
}

/// A confirmed fetch repair resumes the same handler episode; source one cannot enter until it returns.
#[test]
fn q1_irq_fault_retry_keeps_episode_and_pending_source_blocked() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001, 0x01000000]);
    let irq = handler();
    let recovery = image(&[
        0xe0320003, 0x02000001, 0x04000001, 0xe0300051, 0x02000001, 0xe0310004,
    ]);
    let (mut m, w, h, _, _, d) = fixture(&worker, &irq);
    let r = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Fault(d), r).unwrap();
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    m.step().unwrap();
    m.inject_fetch_failure(h, 0).unwrap();
    assert!(
        matches!(m.step().unwrap(),Step::Fault{transition:Transition::Transferred{to,..},..} if to==r)
    );
    let occurrence = m.contexts.event_read(0, EventField::Occurrence).value;
    assert_eq!(m.cpu(h).unwrap().pc, 0);
    m.devices.pend(1);
    m.confirm_fetch_repair(occurrence).unwrap();
    for _ in 0..6 {
        m.step().unwrap();
    }
    assert_eq!(m.contexts.current(0), Some(h));
    assert!(m.devices.ia());
    assert_eq!(m.contexts.event_read(0, EventField::Info0).value, 0);
    assert_eq!(m.cpu(h).unwrap().pc, 0);
    for _ in 0..12 {
        m.step().unwrap();
    }
    assert_eq!(m.contexts.current(0), Some(w));
    assert!(matches!(
        m.step().unwrap(),
        Step::Interrupt { source: 1, .. }
    ));
    assert_eq!(m.cpu(w).unwrap().pc, 12);
}

/// Refused switch advances normally, exit has no successor, and the scheduler cannot yield back to the retired caller.
#[test]
fn switch_yield_and_exit_commit_only_callers_successor() {
    let worker = image(&[0x04000001, 0xe0030000, 0x02000001, 0xe0310001]);
    let irq = handler();
    let scheduler = image(&[0xe0310000, 0x02000001, 0x01000000]);
    let (mut m, w, _, _, _, d) = fixture(&worker, &irq);
    let s = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0),
            &scheduler,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Scheduler(s), w).unwrap();
    m.contexts.provision_route(Route::Scheduler(w), s).unwrap();
    // Host admission supplies opaque context references as arguments, not guest PCs.
    m.step().unwrap();
    // The constant 1 is not an installed context: no disclosure, ordinary refusal.
    m.step().unwrap();
    assert_eq!(m.cpu(w).unwrap().stack, vec![1]);
    assert_eq!(m.cpu(w).unwrap().pc, 8);
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.contexts.state(w), Some(State::Terminated));
    assert_eq!(m.cpu(w).unwrap().pc, 12); // EXIT has no successor
    assert_eq!(m.contexts.current(0), Some(s));
    m.step().unwrap();
    assert_eq!(m.cpu(s).unwrap().stack, vec![1]); // retired route refuses
}

/// Repeated deliveries re-enter at the handler's saved successor while the worker stays at its original PC.
#[test]
fn q5_second_source_runs_at_saved_successor_before_worker() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001, 0x04000055]);
    let irq = handler();
    let (mut m, w, h, _, _, _) = fixture(&worker, &irq);
    for _ in 0..3 {
        m.step().unwrap();
    }
    for episode in 0..16 {
        m.devices.pend(episode % 2);
        assert!(matches!(m.step().unwrap(), Step::Interrupt { .. }));
        assert_eq!(m.cpu(w).unwrap().pc, 12);
        if episode > 0 {
            assert_eq!(m.cpu(h).unwrap().pc, 48);
            m.step().unwrap();
            m.step().unwrap();
        }
        for _ in 0..12 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(h).unwrap().stack, vec![0]);
        assert_eq!(m.cpu(w).unwrap().pc, 12);
    }
    m.step().unwrap();
    assert_eq!(m.cpu(w).unwrap().stack, vec![0x55]);
}

/// Completing source zero and pending source one do not change the event source until the handler returns.
#[test]
fn q6_source_zero_is_stable_after_completion_and_new_pending() {
    let worker = image(&[0x04000001, 0xe0010000, 0x02000001, 0x01000000]);
    let irq = image(&[
        0xe0320001, 0x02000002, 0x04000001, 0x04000008, 0x04000000, 0xe0330006, 0x02000001,
        0xe0320001, 0x02000002, 0xe0310002,
    ]);
    let (mut m, w, h, _, _, _) = fixture(&worker, &irq);
    for _ in 0..3 {
        m.step().unwrap();
    }
    m.devices.pend(0);
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.cpu(h).unwrap().stack, vec![0, 0]);
    m.devices.pend(1);
    for _ in 0..7 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(h).unwrap().stack, vec![0, 0]);
    assert_eq!(m.devices.irq_event(true).unwrap().source(), 0);
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.contexts.current(0), Some(w));
    assert!(matches!(
        m.step().unwrap(),
        Step::Interrupt { source: 1, .. }
    ));
    assert_eq!(m.cpu(w).unwrap().pc, 12);
}

/// Builds the persistent handler that clears the timer and completes the captured source before returning.
fn handler() -> Image {
    image(&[
        0x04000002, 0x04000008, 0x05ffffff, 0xe0330007, 0x02000001, 0x04000001, 0x04000008,
        0xe0320001, 0x02000001, 0xe0330006, 0x02000001, 0xe0310002, 0x02000001, 0x10fffff3,
    ])
}
/// A timer tick at each arithmetic boundary preserves the worker state and the final value `36`.
#[test]
fn timer_at_every_native_boundary_preserves_calculation() {
    let worker = image(&[
        0x04000001, 0xe0010000, 0x02000001, 0x04000007, 0x04000005, 0x086a0000, 0x04000003,
        0x086c0000, 0x01000000,
    ]);
    let irq = handler();
    for boundary in 3..=8 {
        let (mut m, w, h, _, timer, d) = fixture(&worker, &irq);
        for _ in 0..boundary {
            m.step().unwrap();
        }
        let before = (
            m.cpu(w).unwrap().pc,
            m.cpu(w).unwrap().stack.clone(),
            m.cpu(w).unwrap().depth,
        );
        m.devices.write(d.raw(), timer, 8, 8, 1).unwrap();
        m.devices.advance_ticks(1);
        assert!(matches!(
            m.step().unwrap(),
            Step::Interrupt { source: 0, .. }
        ));
        assert_eq!(m.cpu(h).unwrap().stack, Vec::<u64>::new());
        for _ in 0..12 {
            m.step().unwrap();
        }
        assert_eq!(m.contexts.current(0), Some(w));
        assert_eq!(
            (
                m.cpu(w).unwrap().pc,
                m.cpu(w).unwrap().stack.clone(),
                m.cpu(w).unwrap().depth
            ),
            before
        );
        while m.cpu(w).unwrap().pc < 32 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(w).unwrap().stack, vec![36]);
    }
}
