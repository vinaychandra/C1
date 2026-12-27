//! Native retirement and release across protected contexts and memory ownership.
//! Retirement ends execution and withdraws domain backing; release removes the
//! retired context's resident CPU and invalidates its handle.

use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*};
#[path = "support/irq.rs"]
mod irq;

/// Builds a native entry with space for lifecycle operands and returned status.
fn image(words: &[u32], params: usize) -> Image {
    let mut i = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    let mut f = Function {
        peak: 16,
        ..Default::default()
    };
    f.sig.params = vec![Ty::I64; params];
    i.functions.push(f);
    i.exports.insert("run".into(), 0);
    i
}
/// Installs a worker with an explicit stack identity and boot arguments.
fn provision<'a>(
    m: &mut Machine<'a>,
    d: DomainId,
    code: &'a Image,
    args: &[u64],
    stack: u64,
) -> ContextId {
    m.provision(
        d,
        ContextSpec::worker(stack, stack, stack, 0),
        code,
        "run",
        args,
        Config::default(),
    )
    .unwrap()
}
/// Keeps a small native image alive for fixtures that construct it at the call site.
fn code(words: &[u32], params: usize) -> &'static Image {
    Box::leak(Box::new(image(words, params)))
}
/// Limits the caller's management power to one target domain.
fn permission(power: Power, domain: DomainId) -> Permission {
    Permission {
        power,
        scope: Scope::Domain(domain),
    }
}

/// Missing power or failed backing withdrawal must not partially retire the target's protected context.
#[test]
fn refusal_checks_current_scope_and_preserves_backing() {
    use c1_platform::ownership::{AddressWidth, Rights, Width};
    for mode in 0..4 {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let target = c.provision_domain([]).unwrap();
        let p = permission(Power::Terminate, target);
        let manager = c
            .provision_domain(if mode == 0 { vec![] } else { vec![p] })
            .unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let owner = m.memory_domain(target).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(owner, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_memory(owner, mem, Rights::RW)
            .unwrap();
        let victim = provision(&mut m, target, code(&[0x01000000], 0), &[], 1);
        let raw = if mode == 2 { u64::MAX } else { target.raw() };
        let caller = provision(&mut m, manager, code(&[0xe0300004], 1), &[raw], 2);
        m.contexts.bootstrap(0, caller).unwrap();
        if mode == 1 {
            assert_eq!(m.contexts.drop_authority(0, &[p]), Status::Success);
        }
        if mode == 3 {
            // Trusted host desynchronization: withdrawal must refuse, not mark Contexts dead.
            m.ownership_mut()
                .provision_retirement_scope(owner, owner)
                .unwrap();
            m.ownership_mut().terminate(owner, owner).unwrap();
        }
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        assert_eq!(m.cpu(caller).unwrap().stack, [1]);
        assert_eq!(m.contexts.state(victim), Some(State::Suspended));
        assert_eq!(m.contexts.current(0), Some(caller));
        assert_eq!(m.contexts.masks(0), Some((false, false)));
        if mode != 3 {
            assert_eq!(
                m.ownership_mut()
                    .load(owner, binding, 0, 0, Width::B4, false)
                    .unwrap(),
                0
            );
        }
    }
}

/// A delegated load survives retirement of the relay, but faults precisely after retirement of the memory owner.
#[test]
fn delegated_native_access_survives_intermediate_death_not_owner_death() {
    use c1_platform::ownership::{AddressWidth, Rights, Width};
    for kill_owner in [false, true] {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let owner = c.provision_domain([]).unwrap();
        let middle = c.provision_domain([]).unwrap();
        let reader = c.provision_domain([]).unwrap();
        let target = if kill_owner { owner } else { middle };
        let manager = c
            .provision_domain([permission(Power::Terminate, target)])
            .unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let o = m.memory_domain(owner).unwrap();
        let mid = m.memory_domain(middle).unwrap();
        let r = m.memory_domain(reader).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(o, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let own = m.ownership_mut().bind_memory(o, mem, Rights::RW).unwrap();
        m.ownership_mut()
            .store(o, own, 0, 0, Width::B4, false, 42)
            .unwrap();
        let g = m
            .ownership_mut()
            .issue(o, mem, 0, 1, mid, Rights::READ)
            .unwrap();
        let g2 = m
            .ownership_mut()
            .delegate(mid, g, 0, 1, r, Rights::READ)
            .unwrap();
        let window = m
            .ownership_mut()
            .create_window(r, AddressWidth::I32, 1)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_window(r, window, Rights::READ)
            .unwrap();
        m.ownership_mut()
            .map_window(r, window, 0, g2, 0, 1, Rights::READ)
            .unwrap();
        let mut read = image(&[0x40000000, 0xe0310000, 0x04000000, 0x40000000], 1);
        read.memories.push(c1_isa::Memory {
            min: 1,
            ..Default::default()
        });
        let read = Box::leak(Box::new(read));
        let worker = m
            .provision_mapped(
                reader,
                ContextSpec::worker(1, 1, 1, 0),
                read,
                "run",
                &[0],
                Config::default(),
                &[binding],
            )
            .unwrap();
        let caller = provision(
            &mut m,
            manager,
            code(&[0xe0300004, 0xe0310000], 1),
            &[target.raw()],
            2,
        );
        m.contexts
            .provision_route(Route::Scheduler(worker), caller)
            .unwrap();
        m.contexts
            .provision_route(Route::Scheduler(caller), worker)
            .unwrap();
        m.contexts.bootstrap(0, worker).unwrap();
        m.step().unwrap();
        assert_eq!(m.cpu(worker).unwrap().stack, [42]);
        for _ in 0..4 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(caller).unwrap().stack, [0, 0]);
        let step = m.step().unwrap();
        if kill_owner {
            let Step::Fault { fault, .. } = step else {
                panic!("withdrawn owner grant must fault")
            };
            assert_eq!(fault.cause, 0x24);
            assert_eq!(m.cpu(worker).unwrap().stack, [42, 0, 0]);
        } else {
            assert!(matches!(step, Step::Instruction { .. }));
            assert_eq!(m.cpu(worker).unwrap().stack, [42, 0, 42]);
            m.ownership_mut().revoke(o, g).unwrap();
            assert!(
                m.ownership_mut()
                    .load(r, binding, 0, 0, Width::B4, false)
                    .is_err()
            );
        }
    }
}

/// Self-retirement saves no success result or next PC; the core runs its successor or stops fatally.
#[test]
fn self_retirement_never_commits_a_resumable_successor() {
    for successor in [false, true] {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c
            .provision_domain([Permission {
                power: Power::Terminate,
                scope: Scope::AllDomains,
            }])
            .unwrap();
        let other = c.provision_domain([]).unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let caller = provision(&mut m, d, code(&[0xe0300004], 1), &[d.raw()], 1);
        let next = provision(&mut m, other, code(&[0x01000000], 0), &[], 2);
        if successor {
            m.contexts
                .provision_route(Route::Scheduler(caller), next)
                .unwrap();
        }
        m.contexts.bootstrap(0, caller).unwrap();
        m.step().unwrap();
        assert_eq!(m.contexts.state(caller), Some(State::Terminated));
        assert_eq!(m.cpu(caller).unwrap().pc, 0);
        assert_eq!(m.cpu(caller).unwrap().stack, [d.raw()]);
        if successor {
            assert_eq!(m.contexts.current(0), Some(next));
            assert!(
                matches!(m.step().unwrap(), Step::Instruction { context, .. } if context == next)
            );
        } else {
            assert_eq!(m.contexts.fatal_reason(0), Some(12));
            assert_eq!(m.step().unwrap(), Step::Stopped);
        }
    }
}

/// Retirement of the active IRQ domain refuses, and native return still resumes the suspended worker.
#[test]
fn active_irq_refuses_retirement_without_losing_continuation() {
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c
        .provision_domain([
            Permission {
                power: Power::Terminate,
                scope: Scope::AllDomains,
            },
            Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            },
        ])
        .unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let worker = provision(&mut m, d, code(&[0x01000000], 0), &[], 1);
    let h = m
        .provision(
            d,
            ContextSpec::worker(2, 2, 2, 0).with_role(Role::Irq(0)),
            code(&[0xe0300004, 0xe0310002], 1),
            "run",
            &[d.raw()],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.bootstrap(0, worker).unwrap();
    m.contexts.exchange_ie(0, 1).unwrap();
    // Host event injection; lifecycle and IRQ.RETURN execute as native words.
    assert!(matches!(
        m.contexts.request_irq(0, 0),
        Transition::Transferred { .. }
    ));
    m.step().unwrap();
    assert_eq!(m.cpu(h).unwrap().stack, [1]);
    assert_eq!(m.contexts.state(worker), Some(State::Suspended));
    assert_eq!(m.contexts.masks(0), Some((true, true)));
    m.step().unwrap();
    assert_eq!(m.contexts.current(0), Some(worker));
    assert_eq!(m.contexts.masks(0), Some((true, false)));
}

/// A live target or missing release power leaves the resident CPU, protected state and masks intact.
#[test]
fn release_refuses_live_or_unauthorized_targets() {
    for retired in [false, true] {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let manager = c
            .provision_domain(if retired {
                vec![]
            } else {
                vec![permission(Power::Release, d)]
            })
            .unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let victim = provision(&mut m, d, code(&[0xe0310001], 0), &[], 1);
        let caller = provision(&mut m, manager, code(&[0xe0300021], 1), &[victim.raw()], 2);
        m.contexts
            .provision_route(Route::Scheduler(victim), caller)
            .unwrap();
        m.contexts
            .bootstrap(0, if retired { victim } else { caller })
            .unwrap();
        if retired {
            m.step().unwrap();
        }
        let state = m.contexts.state(victim);
        let masks = m.contexts.masks(0);
        m.step().unwrap();
        assert_eq!(m.cpu(caller).unwrap().stack, [1]);
        assert!(m.cpu(victim).is_some());
        assert_eq!(m.contexts.state(victim), state);
        assert_eq!(m.contexts.masks(0), masks);
    }
}

/// After the IRQ-bracketed release, both a repeated release and an attempted switch to that handle refuse.
#[test]
fn release_discards_retired_cpu_and_stale_handles() {
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let target = c
        .provision_domain([Permission {
            power: Power::InterruptEnable,
            scope: Scope::Core(0),
        }])
        .unwrap();
    let manager = c
        .provision_domain([
            permission(Power::Release, target),
            permission(Power::Schedule, target),
        ])
        .unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let victim = provision(&mut m, target, code(&[0xe0310001], 0), &[], 1);
    let caller = provision(
        &mut m,
        manager,
        code(
            &[0xe0300021, 0x02000001, 0xe0300021, 0x02000001, 0xe0030000],
            3,
        ),
        &[victim.raw(); 3],
        2,
    );
    m.contexts
        .provision_route(Route::Scheduler(victim), caller)
        .unwrap();
    m.contexts.bootstrap(0, victim).unwrap();
    let irq = irq::Probe::install(&mut m, manager);
    m.step().unwrap();
    assert_eq!(m.contexts.state(victim), Some(State::Terminated));
    irq.around(&mut m);
    assert_eq!(
        m.cpu(caller).unwrap().stack,
        [victim.raw(), victim.raw(), 0]
    );
    assert!(m.cpu(victim).is_none());
    assert_eq!(m.contexts.state(victim), None);
    assert_eq!(
        m.contexts.switch(0, victim),
        Transition::Stayed(Status::Unavailable)
    );
    m.step().unwrap();
    m.step().unwrap();
    assert_eq!(m.cpu(caller).unwrap().stack, [victim.raw(), 1]);
    m.step().unwrap();
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(m.cpu(caller).unwrap().stack, [1]);
}

/// A missing lifecycle operand faults at the request PC without changing the stack or memory backing.
#[test]
fn lifecycle_stack_preflight_does_not_withdraw_a_target() {
    use c1_platform::ownership::{AddressWidth, Rights};
    for form in [0xe0300004, 0xe0300021] {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c
            .provision_domain([Permission {
                power: Power::Terminate,
                scope: Scope::AllDomains,
            }])
            .unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let owner = m.memory_domain(d).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(owner, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_memory(owner, mem, Rights::RW)
            .unwrap();
        let caller = provision(&mut m, d, code(&[form], 0), &[], 1);
        m.contexts.bootstrap(0, caller).unwrap();
        let Step::Fault { fault, .. } = m.step().unwrap() else {
            panic!("missing operand")
        };
        assert_eq!(fault.cause, 0x31);
        assert_eq!(m.cpu(caller).unwrap().pc, 0);
        assert!(m.cpu(caller).unwrap().stack.is_empty());
        assert_eq!(m.ownership_mut().size(owner, binding).unwrap(), 1);
        assert!(m.memory_domain(d).is_ok());
    }
}

/// Success retires the victim and closes the matching ownership binding even when the two ID spaces differ.
#[test]
fn native_retirement_withdraws_backing_before_reporting_success() {
    use c1_platform::ownership::{AddressWidth, Rights, Width};
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let target = c.provision_domain([]).unwrap();
    let manager = c
        .provision_domain([permission(Power::Terminate, target)])
        .unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
    // Deliberately allocate in reverse order: raw identity spaces are not interchangeable.
    m.memory_domain(manager).unwrap();
    let owner = m.memory_domain(target).unwrap();
    let mem = m
        .ownership_mut()
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(owner, mem, Rights::RW)
        .unwrap();
    let victim = provision(&mut m, target, code(&[0x01000000], 0), &[], 1);
    let caller = provision(
        &mut m,
        manager,
        code(&[0xe0300004, 0x02000001, 0xe0300004], 2),
        &[target.raw(); 2],
        2,
    );
    m.contexts.bootstrap(0, caller).unwrap();
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    assert_eq!(m.cpu(caller).unwrap().stack, [target.raw(), 0]);
    assert_eq!(m.contexts.state(victim), Some(State::Terminated));
    assert!(
        m.ownership_mut()
            .load(owner, binding, 0, 0, Width::B4, false)
            .is_err()
    );
    assert!(m.memory_domain(target).is_err());
    m.step().unwrap();
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    assert_eq!(m.cpu(caller).unwrap().stack, [1]);
    assert_eq!(m.contexts.state(victim), Some(State::Terminated));
}
