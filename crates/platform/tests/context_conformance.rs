//! Native dispatch, retirement and fault-event lifetimes.
//!
//! Compare restricted IRQ return with ordinary scheduling, then follow latched
//! and pending faults through a recovery context's yield or death.

use c1_cpu::Config;
use c1_isa::{DEFAULT_FEATURES, Function, Image, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*};

const NOP: u32 = 0x01000000;
const DROP: u32 = 0x02000001;
const SWITCH: u32 = 0xe0030000;
const YIELD: u32 = 0xe0310000;
const EXIT: u32 = 0xe0310001;
const IRQ_RETURN: u32 = 0xe0310002;
const IRQ_SCHEDULE: u32 = 0xe0310003;
const CAUSE: u32 = 0xe0320000;
const INFO_0: u32 = 0xe0320001;
const OCCURRENCE: u32 = 0xe0320003;
const ACCEPT: u32 = 0xe0300050;
const RESOLVE: u32 = 0xe0300051;
const RETIRE: u32 = 0x04000000; // CONST 0 (FAULT.RESOLVE mode)
const RETRY: u32 = 0x04000001; // CONST 1 (FAULT.RESOLVE mode)
const ILLEGAL_B: u32 = 0xffffffff;
const ILLEGAL_C: u32 = 0xfffffffe;

/// Ordinary dispatch consumes the very suspension that restricted IRQ return refused.
#[test]
fn q4_later_suspension_remains_eligible_for_ordinary_dispatch() {
    let worker = image(&[NOP, NOP], 0);
    let handler = image(&[IRQ_RETURN, INFO_0, IRQ_SCHEDULE], 0);
    let scheduler = image(&[SWITCH], 1);
    let remote = image(&[NOP], 0);
    let mut c = Contexts::new([DEFAULT_FEATURES; 2]);
    let d = c
        .provision_domain([Permission {
            power: Power::InterruptEnable,
            scope: Scope::Core(0),
        }])
        .unwrap();
    let manager = c
        .provision_domain([Permission {
            power: Power::Schedule,
            scope: Scope::AllDomains,
        }])
        .unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let w = resident(&mut m, d, 1, Role::Worker, &worker, &[]);
    let h = resident(&mut m, d, 2, Role::Irq(0), &handler, &[]);
    let s = resident(&mut m, manager, 3, Role::Worker, &scheduler, &[w.raw()]);
    let r = resident(&mut m, manager, 4, Role::Worker, &remote, &[]);
    bind(&mut m, Route::Irq(0), h);
    bind(&mut m, Route::IrqScheduler(0), s);
    bind(&mut m, Route::Scheduler(w), r);
    m.contexts.bootstrap(0, w).unwrap();
    m.contexts.bootstrap(1, r).unwrap();
    native(&mut m, w, &[0]);
    m.contexts.exchange_ie(0, 1).unwrap();
    // Host-only interrupt injection and serialized authoritative transitions on
    // core 1. Machine executes the IRQ and scheduler instructions on core 0.
    assert_eq!(
        m.contexts.request_irq(0, 5),
        Transition::Transferred { from: w, to: h }
    );
    assert_eq!(
        m.contexts.switch(1, w),
        Transition::Transferred { from: r, to: w }
    );
    assert_eq!(
        m.contexts.yield_now(1),
        Transition::Transferred { from: w, to: r }
    );
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(m.contexts.masks(0), Some((true, true)));
    assert_eq!(m.contexts.state(w), Some(State::Suspended));
    assert_eq!(m.cpu(w).unwrap().pc, 4);
    native(&mut m, h, &[4]);
    assert_eq!(m.cpu(h).unwrap().stack, [Status::Unavailable as u64, 5, 0]);
    transfer(&mut m, h, s);
    assert_eq!(m.contexts.masks(0), Some((true, false)));
    transfer(&mut m, s, w);
    native(&mut m, w, &[4]);
}

/// Packages raw words as `run` with I64 arguments and room for event reads.
fn image(words: &[u32], params: usize) -> Image {
    let mut root = Function {
        peak: 12,
        ..Default::default()
    };
    root.sig.params = vec![Ty::I64; params];
    Image {
        words: words.to_vec(),
        functions: vec![root],
        exports: [("run".into(), 0)].into(),
        ..Default::default()
    }
}

/// Provisions a context in the given role with distinct stack IDs across residents.
fn resident<'a>(
    m: &mut Machine<'a>,
    domain: DomainId,
    stack: u64,
    role: Role,
    code: &'a Image,
    args: &[u64],
) -> ContextId {
    m.provision(
        domain,
        ContextSpec::worker(stack, stack, stack, 0).with_role(role),
        code,
        "run",
        args,
        Config::default(),
    )
    .unwrap()
}

/// Grants scheduling authority over just the named domain.
fn schedule(domain: DomainId) -> Permission {
    Permission {
        power: Power::Schedule,
        scope: Scope::Domain(domain),
    }
}

/// Installs a route through trusted setup rather than a guest request.
fn bind(m: &mut Machine<'_>, route: Route, target: ContextId) {
    m.contexts.provision_route(route, target).unwrap();
}

/// Checks a run of native instructions by resident and byte PC.
fn native(m: &mut Machine<'_>, context: ContextId, pcs: &[u64]) {
    for &pc in pcs {
        assert_eq!(m.step().unwrap(), Step::Instruction { context, pc });
    }
}

/// Expects the next guest instruction to transfer between these exact residents.
fn transfer(m: &mut Machine<'_>, from: ContextId, to: ContextId) {
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred { from, to })
    );
}

/// Checks both the native fault diagnostic and the context it dispatches to.
fn fault(m: &mut Machine<'_>, from: ContextId, to: ContextId, cause: u16, info0: u64) {
    let Step::Fault {
        context,
        fault,
        transition,
    } = m.step().unwrap()
    else {
        panic!("expected fault in {from:?}");
    };
    assert_eq!(context, from);
    assert_eq!((fault.cause, fault.info0), (cause, info0));
    assert_eq!(transition, Transition::Transferred { from, to });
}

/// Both retirement paths bypass an occupied scheduler, but only root return produces results.
#[test]
fn c2_nested_exit_and_root_return_skip_running_scheduler_or_contain_core() {
    let mut nested = image(&[0x0400002a, 0x18000001, NOP, EXIT, NOP], 0);
    nested.functions.push(Function {
        entry: 12,
        ..Default::default()
    });
    let mut root = image(&[0x0400002a, 0x17000001, NOP], 0);
    root.functions[0].sig.results = vec![Ty::I64];
    let service = image(&[NOP], 0);

    for (code, is_nested) in [(&nested, true), (&root, false)] {
        for has_idle in [true, false] {
            let mut c = Contexts::new([DEFAULT_FEATURES; 2]);
            let worker_domain = c.provision_domain([]).unwrap();
            let manager = c.provision_domain([schedule(worker_domain)]).unwrap();
            let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
            let w = resident(&mut m, worker_domain, 1, Role::Worker, code, &[]);
            let scheduler = resident(&mut m, manager, 2, Role::Worker, &service, &[]);
            let idle = resident(&mut m, manager, 3, Role::Idle(0), &service, &[]);
            bind(&mut m, Route::Scheduler(w), scheduler);
            if has_idle {
                bind(&mut m, Route::Idle(0), idle);
            }
            m.contexts.bootstrap(0, w).unwrap();
            // Serialized authoritative occupancy only; Machine executes on core 0.
            m.contexts.bootstrap(1, scheduler).unwrap();
            native(&mut m, w, if is_nested { &[0, 4] } else { &[0] });
            assert_eq!(m.contexts.masks(0), Some((false, false)));
            let cpu = m.cpu(w).unwrap();
            assert_eq!(
                (cpu.pc, cpu.depth, cpu.function),
                if is_nested { (12, 1, 1) } else { (4, 0, 0) }
            );
            assert_eq!(cpu.stack, [42]);

            if has_idle {
                transfer(&mut m, w, idle);
                assert_eq!(m.contexts.masks(0), Some((true, false)));
                assert!(m.devices.ie());
                native(&mut m, idle, &[0]);
            } else {
                let reason = FatalReason::NoRetirementDestination as u8;
                assert_eq!(
                    m.step().unwrap(),
                    Step::Transition(Transition::Fatal(reason))
                );
                assert_eq!(m.contexts.fatal_reason(0), Some(reason));
                assert_eq!(m.contexts.current(0), None);
                assert_eq!(m.step().unwrap(), Step::Stopped);
            }
            assert_eq!(m.contexts.current(1), Some(scheduler));
            assert_eq!(m.contexts.fatal_reason(1), None);
            assert_eq!(m.contexts.state(w), Some(State::Terminated));
            assert_eq!(
                m.contexts.switch(1, w),
                Transition::Stayed(Status::Terminated)
            );
            let cpu = m.cpu(w).unwrap();
            if is_nested {
                assert_eq!((cpu.pc, cpu.depth, cpu.function), (12, 1, 1));
                assert_eq!(cpu.stack, [42]);
                assert!(cpu.result.is_none());
            } else {
                assert_eq!(cpu.result.as_deref(), Some(&[42][..]));
            }
        }
    }
}

/// Domain authority permits a switch without replacing the worker's bound yield route.
#[test]
fn c7_unbound_authorized_scheduler_can_use_suspension_denied_to_unauthorized_domain() {
    let worker = image(&[YIELD, DROP, YIELD], 0);
    let first = image(&[SWITCH, NOP], 1);
    let denied = image(&[SWITCH, YIELD], 1);
    let second = image(&[SWITCH], 1);
    let mut c = Contexts::new([DEFAULT_FEATURES]);
    let worker_domain = c.provision_domain([]).unwrap();
    let outsider = c.provision_domain([]).unwrap();
    let first_domain = c
        .provision_domain([schedule(worker_domain), schedule(outsider)])
        .unwrap();
    let second_domain = c.provision_domain([schedule(worker_domain)]).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let w = resident(&mut m, worker_domain, 1, Role::Worker, &worker, &[]);
    let u = resident(&mut m, outsider, 4, Role::Worker, &denied, &[w.raw()]);
    let s1 = resident(&mut m, first_domain, 2, Role::Worker, &first, &[u.raw()]);
    let s2 = resident(&mut m, second_domain, 3, Role::Worker, &second, &[w.raw()]);
    bind(&mut m, Route::Scheduler(w), s1);
    bind(&mut m, Route::Scheduler(u), s2);
    m.contexts.bootstrap(0, w).unwrap();
    transfer(&mut m, w, s1);
    transfer(&mut m, s1, u);
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(m.contexts.current(0), Some(u));
    assert_eq!(m.cpu(u).unwrap().stack, [Status::Unavailable as u64]);
    assert_eq!(m.contexts.state(w), Some(State::Suspended));
    assert_eq!(m.cpu(w).unwrap().pc, 4);
    transfer(&mut m, u, s2);
    transfer(&mut m, s2, w);
    assert_eq!(m.cpu(s2).unwrap().stack, [Status::Success as u64]);
    assert_eq!(m.cpu(w).unwrap().stack, [Status::Success as u64]);
    native(&mut m, w, &[4]);
    transfer(&mut m, w, s1); // The original designated route did not change.
    native(&mut m, s1, &[4]);
}

/// Reads retain A's diagnostics after B faults and show B only after explicit acceptance.
#[test]
fn c6_native_event_reads_remain_latched_across_preemption_and_pending_fault() {
    let worker_a = image(&[NOP], 0);
    let worker_b = image(&[ILLEGAL_B], 0);
    let handler = image(
        &[
            CAUSE, YIELD, DROP, INFO_0, 0x02000004, // remove the two diagnostic pairs
            OCCURRENCE, DROP, RETIRE, RESOLVE, DROP, INFO_0, 0x02000002, ACCEPT, INFO_0, CAUSE,
        ],
        1,
    );
    let scheduler = image(&[SWITCH, DROP, SWITCH], 2);
    let mut c = Contexts::new([DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let manager = c.provision_domain([schedule(d)]).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let a = resident(&mut m, d, 1, Role::Worker, &worker_a, &[]);
    let b = resident(&mut m, d, 2, Role::Worker, &worker_b, &[]);
    let h = resident(&mut m, d, 3, Role::Recovery, &handler, &[b.raw()]);
    let s = resident(
        &mut m,
        manager,
        4,
        Role::Worker,
        &scheduler,
        &[h.raw(), b.raw()],
    );
    bind(&mut m, Route::Fault(d), h);
    for context in [b, h] {
        bind(&mut m, Route::Scheduler(context), s);
    }
    m.contexts.bootstrap(0, a).unwrap();
    m.inject_fetch_failure(a, 0).unwrap(); // Deterministic synthetic fetch fault on A.
    fault(&mut m, a, h, 0x60, 0);
    assert_eq!(m.cpu(h).unwrap().stack, [b.raw()]); // No implicit event arguments.
    native(&mut m, h, &[0]);
    assert_eq!(m.cpu(h).unwrap().stack, [b.raw(), 0x60, 0]);
    transfer(&mut m, h, s);
    transfer(&mut m, s, b);
    fault(&mut m, b, s, 0, u64::from(ILLEGAL_B));
    assert_eq!(m.contexts.state(b), Some(State::Suspended));
    native(&mut m, s, &[4]);
    transfer(&mut m, s, h);
    assert_eq!(m.cpu(h).unwrap().stack, [b.raw(), 0x60, 0, 0]); // YIELD status only.
    native(&mut m, h, &[8, 12]);
    assert_eq!(m.cpu(h).unwrap().stack, [b.raw(), 0x60, 0, 0, 0]); // A's INFO_0, Success
    native(&mut m, h, &[16, 20, 24, 28, 32]);
    assert_eq!(m.cpu(h).unwrap().stack, [b.raw(), 0]);
    assert_eq!(m.contexts.state(a), Some(State::Terminated));
    native(&mut m, h, &[36, 40]);
    assert_eq!(m.cpu(h).unwrap().stack, [b.raw(), 0, 1]); // No current event.
    native(&mut m, h, &[44, 48]);
    assert_eq!(m.cpu(h).unwrap().stack, [0]); // ACCEPT status only.
    native(&mut m, h, &[52, 56]);
    assert_eq!(m.cpu(h).unwrap().stack, [0, u64::from(ILLEGAL_B), 0, 0, 0]);
    assert_eq!(
        m.contexts.event_read(0, EventField::Worker),
        EventRead::success(b.raw())
    );
}

/// Handler death retires the worker whose fault it accepted, but leaves queued faults and committed retry intact.
#[test]
fn c3_native_handler_death_preserves_pending_and_committed_retry() {
    const ILLEGAL_A: u32 = 0xfffffffd;
    let worker_a = image(&[NOP, ILLEGAL_A], 0);
    let worker_b = image(&[ILLEGAL_B], 0);
    let worker_c = image(&[ILLEGAL_C], 0);
    let scheduler = image(&[SWITCH, DROP, SWITCH, DROP, SWITCH, DROP, SWITCH], 4);
    for accepted_b in [false, true] {
        let mut handler_words = vec![YIELD, DROP, OCCURRENCE, DROP, RETRY, RESOLVE, DROP];
        if accepted_b {
            handler_words.push(ACCEPT);
        }
        handler_words.push(ILLEGAL_C);
        let handler = image(&handler_words, 1);
        let mut replacement_words = vec![OCCURRENCE, DROP, RETIRE, RESOLVE, DROP, ACCEPT, DROP];
        if !accepted_b {
            replacement_words.extend([OCCURRENCE, DROP, RETIRE, RESOLVE, DROP]);
        }
        replacement_words.extend([ACCEPT, INFO_0]);
        let replacement = image(&replacement_words, 2);
        let mut c = Contexts::new([DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let manager = c.provision_domain([schedule(d)]).unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let a = resident(&mut m, d, 1, Role::Worker, &worker_a, &[]);
        let b = resident(&mut m, d, 2, Role::Worker, &worker_b, &[]);
        let c = resident(&mut m, d, 3, Role::Worker, &worker_c, &[]);
        let h = resident(&mut m, d, 4, Role::Recovery, &handler, &[b.raw()]);
        let r = resident(
            &mut m,
            d,
            5,
            Role::Recovery,
            &replacement,
            &[c.raw(), b.raw()],
        );
        let s = resident(
            &mut m,
            manager,
            6,
            Role::Worker,
            &scheduler,
            &[a.raw(), h.raw(), c.raw(), b.raw()],
        );
        bind(&mut m, Route::Fault(d), h);
        for context in [b, c, h] {
            bind(&mut m, Route::Scheduler(context), s);
        }
        m.contexts.bootstrap(0, a).unwrap();
        m.inject_fetch_failure(a, 0).unwrap();
        fault(&mut m, a, h, 0x60, 0);
        let event_a = m.contexts.event_read(0, EventField::Occurrence);
        assert_eq!(event_a.status, Status::Success);
        m.confirm_fetch_repair(event_a.value).unwrap();
        transfer(&mut m, h, s);
        transfer(&mut m, s, b);
        fault(&mut m, b, s, 0, u64::from(ILLEGAL_B));
        native(&mut m, s, &[4]);
        transfer(&mut m, s, c);
        fault(&mut m, c, s, 0, u64::from(ILLEGAL_C));
        native(&mut m, s, &[12]);
        transfer(&mut m, s, h);
        native(&mut m, h, &[4, 8, 12, 16, 20]);
        assert_eq!(m.cpu(h).unwrap().stack, [b.raw(), 0]); // Committed Retry for A.
        native(&mut m, h, &[24]);
        if accepted_b {
            native(&mut m, h, &[28]);
            assert_eq!(m.cpu(h).unwrap().stack, [0]);
            assert_eq!(
                m.contexts.event_read(0, EventField::Worker),
                EventRead::success(b.raw())
            );
        }
        fault(&mut m, h, s, 0, u64::from(ILLEGAL_C));
        assert_eq!(m.contexts.state(h), Some(State::Terminated));
        assert_eq!(m.contexts.state(a), Some(State::Suspended));
        assert_eq!(
            m.contexts.state(b),
            Some(if accepted_b {
                State::Terminated
            } else {
                State::Suspended
            })
        );
        assert_eq!(m.contexts.state(c), Some(State::Suspended));
        assert_eq!(
            m.contexts.switch(0, c),
            Transition::Stayed(Status::Unavailable)
        );
        native(&mut m, s, &[20]);
        transfer(&mut m, s, a);
        native(&mut m, a, &[0]); // Retry remains effective after H dies.

        // Trusted host route publication, run as the owning domain; all fault,
        // dispatch and replacement acceptance instructions are native.
        assert_eq!(
            m.contexts.bind_route(0, Route::Fault(d), Some(r)),
            Status::Success
        );
        fault(&mut m, a, r, 0, u64::from(ILLEGAL_A));
        native(&mut m, r, &[0, 4, 8, 12, 16, 20]); // Retire A's new fault; try B.
        let expected_b = if accepted_b {
            Status::Unavailable
        } else {
            Status::Success
        };
        assert_eq!(m.cpu(r).unwrap().stack, [c.raw(), expected_b as u64]);
        native(&mut m, r, &[24]);
        let accept_c_pc = if accepted_b {
            28
        } else {
            assert_eq!(
                m.contexts.event_read(0, EventField::Info0),
                EventRead::success(u64::from(ILLEGAL_B))
            );
            native(&mut m, r, &[28, 32, 36, 40, 44]);
            assert_eq!(m.contexts.state(b), Some(State::Terminated));
            48
        };
        native(&mut m, r, &[accept_c_pc, accept_c_pc + 4]);
        assert_eq!(m.cpu(r).unwrap().stack, [0, u64::from(ILLEGAL_C), 0]);
        assert_eq!(
            m.contexts.event_read(0, EventField::Worker),
            EventRead::success(c.raw())
        );
    }
}
